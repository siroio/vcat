// A single clockwise triangle covers the viewport. Texture coordinates refer
// to the visible picture, independent of the decoder's coded dimensions.
struct Vertex {
    float4 position : SV_POSITION;
    float2 uv : TEXCOORD0;
};

Vertex vertex(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.position = float4(v.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return v;
}

Texture2D source : register(t0);
Texture2D chroma : register(t1);
SamplerState bilinear : register(s0);

cbuffer Video : register(b0) {
    float2 visible;
    float2 lastY;
    float2 lastUV;
    float2 offset;
    float2 scale;
    float2 weights;
    float isHLG;
    float primaries;
    float peakPQ;
    float padding;
    float2 origin;
};

float3 sampleVideo(Vertex v) {
    float2 uv = v.uv * visible + origin;
    float4 sample0 = source.Sample(bilinear, min(uv, lastY));
    if (scale.x == 0)
        return sample0.rgb;

    float y = (sample0.r - offset.x) * scale.x;
    float2 cbcr = (chroma.Sample(bilinear, min(uv, lastUV)).rg - offset.y) * scale.y;
    float2 rb = y + 2 * (1 - weights) * cbcr.yx;
    float g = (y - dot(weights, rb)) / (1 - weights.x - weights.y);
    return float3(rb.x, g, rb.y);
}

// Separate SDR and HDR entry points keep the HDR arithmetic out of SDR playback.
float4 pixel(Vertex v) : SV_TARGET {
    return float4(sampleVideo(v), 1);
}

float4 divider() : SV_TARGET {
    return float4(1, 171.0 / 255.0, 85.0 / 255.0, 1);
}

// Only the thumbnail uses this shader. Keep the 1 px amber outline and
// 2 px matte crisp regardless of the thumbnail's scale or aspect ratio.
float4 preview(Vertex v) : SV_TARGET {
    float2 stepUV = fwidth(v.uv);
    float2 edge = min(v.uv, 1 - v.uv);
    if (any(edge < stepUV))
        return divider();
    float2 border = 3 * stepUV;
    if (any(edge < border))
        return float4(0, 0, 0, 1);
    float2 uv = (v.uv - border) / (1 - 2 * border);
    return float4(source.SampleLevel(bilinear, uv, 0).rgb, 1);
}

// BT.2100 PQ (SMPTE ST 2084). Absolute luminance is in cd/m^2.
static const float m1 = 2610.0 / 16384.0;
static const float m2 = 2523.0 / 32.0;
static const float c1 = 3424.0 / 4096.0;
static const float c2 = 2413.0 / 128.0;
static const float c3 = 2392.0 / 128.0;

float3 pqToNits(float3 code) {
    float3 p = pow(code, 1.0 / m2);
    return 10000.0 * pow(max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1);
}

float nitsToPQ(float nits) {
    float p = pow(nits / 10000.0, m1);
    return pow((c1 + c2 * p) / (1.0 + c3 * p), m2);
}

// Subtitle pixels are premultiplied before filtering. In native HDR10,
// convert unassociated sRGB to BT.2020 PQ at 203 cd/m² reference white.
float4 subtitle(Vertex v) : SV_TARGET {
    float4 color = source.Sample(bilinear, v.uv * visible + origin);
    if (peakPQ == 0 || color.a == 0)
        return color;
    float3 srgb = saturate(color.rgb / color.a);
    float3 linearRGB = srgb <= 0.04045 ? srgb / 12.92
        : pow((srgb + 0.055) / 1.055, 2.4);
    float3 nits = 203 * mul(float3x3(
        0.627404, 0.329283, 0.043313,
        0.069097, 0.919540, 0.011362,
        0.016391, 0.088013, 0.895595), linearRGB);
    float3 pq = float3(nitsToPQ(nits.r), nitsToPQ(nits.g), nitsToPQ(nits.b));
    return float4(pq * color.a, color.a);
}

// BT.2100 HLG inverse OETF. The reference OOTF follows the primary conversion.
float3 hlgToScene(float3 code) {
    return code <= 0.5 ? code * code / 3.0
        : (exp((code - 0.55991073) / 0.17883277) + 0.28466892) / 12.0;
}

// Linear light, D65 white point. These matrices preserve CIE Y.
float3 toRec709(float3 rgb) {
    if (primaries == 9)
        return mul(float3x3(
             1.660491, -0.587641, -0.072850,
            -0.124550,  1.132900, -0.008350,
            -0.018151, -0.100579,  1.118730), rgb);
    if (primaries == 12)
        return mul(float3x3(
             1.224940, -0.224940,  0.000000,
            -0.042057,  1.042057,  0.000000,
            -0.019638, -0.078636,  1.098274), rgb);
    return rgb;
}

// BT.2390 YRGB mapping with zero black and a 100 cd/m^2 SDR target. With
// this knee the Hermite spline simplifies to a cubic in (1 - t).
float mapLuminance(float nits) {
    const float targetPQ = 0.50807842; // inverse PQ EOTF of 100 cd/m^2
    float knee = 1.5 * targetPQ - 0.5 * peakPQ;
    float code = nitsToPQ(nits);
    if (code <= knee)
        return nits / 100.0;
    float t = saturate((peakPQ - code) / max(peakPQ - knee, 1e-6));
    float mapped = targetPQ - (targetPQ - knee) * t * t * t;
    return saturate(pqToNits(mapped.xxx).r / 100.0);
}

float4 hdr(Vertex v) : SV_TARGET {
    float3 code = saturate(sampleVideo(v));
    float3 rgb = toRec709(isHLG ? hlgToScene(code) : pqToNits(code));
    float y = max(dot(rgb, float3(0.212639, 0.715169, 0.072192)), 0.0);
    // The HLG reference display has a 1000 cd/m^2 peak and system gamma 1.2.
    float nits = isHLG ? 1000.0 * pow(y, 1.2) : y;
    float mapped = mapLuminance(nits);
    rgb *= mapped / max(y, 1e-8);

    // Keep the mapped luminance and hue direction. Pull only out-of-gamut
    // values toward the neutral of equal luminance until they fit Rec.709.
    float lo = min(rgb.r, min(rgb.g, rgb.b));
    float hi = max(rgb.r, max(rgb.g, rgb.b));
    float chromaScale = min(mapped / max(mapped - lo, 1e-7),
                            (1.0 - mapped) / max(hi - mapped, 1e-7));
    rgb = saturate(lerp(mapped.xxx, rgb, saturate(chromaScale)));
    float3 srgb = rgb <= 0.0031308 ? 12.92 * rgb
        : 1.055 * pow(rgb, 1.0 / 2.4) - 0.055;
    return float4(srgb, 1);
}
