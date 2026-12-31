#include <metal_stdlib>
using namespace metal;

// Source and Scene use the same float4 layout as scene.rs.
struct Source {
    float4 bounds;
    float4 crop;
    float4 limits;
    float4 levels;
    float4 weights;
};

struct Scene {
    Source current, reference;
    float4 subtitle, preview, mode;
};

struct Raster { float4 position [[position]]; };

vertex Raster vcat_vertex(uint i [[vertex_id]]) {
    Raster result;
    result.position = float4(i == 1 ? 3.f : -1.f, i == 2 ? 3.f : -1.f, 0.f, 1.f);
    return result;
}

constexpr sampler linearSampler(coord::normalized, address::clamp_to_edge, filter::linear);
constant float3 amber = float3(1.f, 171.f / 255.f, 85.f / 255.f);

bool inside(float2 p, float4 box) {
    return all(p >= box.xy) && all(p < box.xy + box.zw);
}

float2 unitUV(float2 p, float4 box) {
    return (p - box.xy) / box.zw;
}

float3 readPixel(float2 uv, constant Source &info, texture2d<float> yTex, texture2d<float> uvTex) {
    float2 at = uv * info.crop.xy + info.crop.zw;
    float4 y0 = yTex.sample(linearSampler, min(at, info.limits.xy), level(0.f));
    if (info.levels.z == 0.f)
        return y0.rgb;
    // NV12 and P010 both use an interleaved chroma plane. Odd visible sizes
    // need independent texture dimensions when a decoder pads the last row.
    float2 cbAt = at * float2(yTex.get_width(), yTex.get_height())
                      / float2(2 * uvTex.get_width(), 2 * uvTex.get_height());
    float2 chroma = uvTex.sample(linearSampler, min(cbAt, info.limits.zw), level(0.f)).rg;
    float y = (y0.r - info.levels.x) * info.levels.z;
    float2 cbcr = (chroma - info.levels.y) * info.levels.w;
    float2 k = info.weights.xy;
    float2 rb = y + 2.f * (1.f - k) * cbcr.yx;
    float g = (y - dot(k, rb)) / (1.f - k.x - k.y);
    return float3(rb.x, g, rb.y);
}

constant float m1 = 2610.f / 16384.f;
constant float m2 = 2523.f / 32.f;
constant float c1 = 3424.f / 4096.f;
constant float c2 = 2413.f / 128.f;
constant float c3 = 2392.f / 128.f;

float3 pqNits(float3 code) {
    float3 p = pow(code, float3(1.f / m2));
    return 10000.f * pow(max(p - c1, 0.f) / (c2 - c3 * p), float3(1.f / m1));
}

float pqCode(float nits) {
    float p = pow(nits / 10000.f, m1);
    return pow((c1 + c2 * p) / (1.f + c3 * p), m2);
}

float3 hlgScene(float3 code) {
    return select(code * code / 3.f, (exp((code - 0.55991073f) / 0.17883277f) + 0.28466892f) / 12.f,
                  code > 0.5f);
}

float3 rec709(float3 rgb, float primaries) {
    if (primaries == 9.f)
        return float3(dot(rgb,float3( 1.660491f, -0.587641f, -0.072850f)),
                      dot(rgb,float3(-0.124550f,  1.132900f, -0.008350f)),
                      dot(rgb,float3(-0.018151f, -0.100579f,  1.118730f)));
    if (primaries == 12.f)
        return float3(dot(rgb,float3( 1.224940f, -0.224940f,  0.000000f)),
                      dot(rgb,float3(-0.042057f,  1.042057f,  0.000000f)),
                      dot(rgb,float3(-0.019638f, -0.078636f,  1.098274f)));
    return rgb;
}

// BT.2390 luminance mapping to a 100-nit SDR display.
float compressNits(float nits, float peak) {
    const float target = 0.50807842f;
    float knee = 1.5f * target - 0.5f * peak;
    float code = pqCode(nits);
    if (code <= knee)
        return nits / 100.f;
    float t = saturate((peak - code) / max(peak - knee, 1e-6f));
    float mapped = target - (target - knee) * t * t * t;
    return saturate(pqNits(float3(mapped)).r / 100.f);
}

float3 displayColor(float3 rgb, constant Source &info, bool edr) {
    rgb = saturate(rgb);
    // RGBA16Float in extended-linear BT.2020. CAEDRMetadata applies the
    // screen-specific output transform. One unit represents 100 cd/m².
    if (edr)
        return pqNits(rgb) / 100.f;
    float curve = info.weights.z;
    if (curve == 0.f)
        return rgb;
    float3 light = rec709(curve < 0.f ? hlgScene(rgb) : pqNits(rgb), abs(curve));
    float y = max(dot(light, float3(0.212639f,0.715169f,0.072192f)), 0.f);
    float nits = curve < 0.f ? 1000.f * pow(y, 1.2f) : y;
    float mapped = compressNits(nits, info.weights.w);
    light *= mapped / max(y, 1e-8f);
    float lo = min(light.r, min(light.g, light.b));
    float hi = max(light.r, max(light.g, light.b));
    float saturation = min(mapped / max(mapped - lo, 1e-7f),
                           (1.f - mapped) / max(hi - mapped, 1e-7f));
    light = saturate(mix(float3(mapped), light, saturate(saturation)));
    return select(light * 12.92f, 1.055f * pow(light, float3(1.f/2.4f)) - 0.055f,
                  light > 0.0031308f);
}

float3 subtitleEDR(float4 ink) {
    float3 srgb = saturate(ink.rgb / max(ink.a, 1e-8f));
    float3 light = select(srgb / 12.92f, pow((srgb + 0.055f) / 1.055f, float3(2.4f)), srgb > 0.04045f);
    return (2.03f * ink.a) * float3(dot(light, float3(0.627404f,0.329283f,0.043313f)),
                                    dot(light, float3(0.069097f,0.919540f,0.011362f)),
                                    dot(light, float3(0.016391f,0.088013f,0.895595f)));
}

fragment float4 vcat_fragment(Raster in [[stage_in]], constant Scene &scene [[buffer(0)]],
                              texture2d<float> current [[texture(0)]],
                              texture2d<float> chroma [[texture(1)]],
                              texture2d<float> other [[texture(2)]],
                              texture2d<float> otherChroma [[texture(3)]],
                              texture2d<float> subtitle [[texture(4)]],
                              texture2d<float> preview [[texture(5)]]) {
    float2 p = in.position.xy;
    bool edr = scene.mode.z > 0.f;
    float3 color = float3(0.f);
    bool inFrame = inside(p,scene.current.bounds);
    if (scene.mode.y > 0.f) {
        // Compare the same normalized position even across different sizes.
        if (inFrame) {
            float2 uv = unitUV(p,scene.current.bounds);
            float3 a = displayColor(readPixel(uv,scene.current,current,chroma),scene.current,false);
            float3 b = displayColor(readPixel(uv,scene.reference,other,otherChroma),scene.reference,false);
            color = saturate(abs(a-b)*scene.mode.y);
        }
    } else if (p.x < scene.mode.x) {
        if (inside(p,scene.reference.bounds)) {
            float2 uv = unitUV(p,scene.reference.bounds);
            color = displayColor(readPixel(uv,scene.reference,other,otherChroma),scene.reference,false);
        }
    } else if (inFrame) {
        if (floor(p.x) == scene.mode.x)
            color = amber;
        else {
            float2 uv = unitUV(p,scene.current.bounds);
            color = displayColor(readPixel(uv,scene.current,current,chroma),scene.current,edr);
        }
    }
    if (inFrame && inside(p,scene.subtitle)) {
        float4 ink = subtitle.sample(linearSampler,unitUV(p,scene.subtitle), level(0.f));
        color = (edr ? subtitleEDR(ink) : ink.rgb) + color * (1.f-ink.a);
    }
    if (inside(p,scene.preview)) {
        float2 local = p - scene.preview.xy;
        float2 d = min(local,scene.preview.zw-local);
        if (any(d < 1.f))
            color = amber;
        else if (any(d < 3.f))
            color = float3(0.f);
        else
            color = preview.sample(linearSampler,(local-3.f)/(scene.preview.zw-6.f),level(0.f)).rgb;
    }
    return float4(color,1.f);
}
