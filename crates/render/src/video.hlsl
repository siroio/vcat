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
};

float4 pixel(Vertex v) : SV_TARGET {
    float2 uv = v.uv * visible;
    float4 sample0 = source.Sample(bilinear, min(uv, lastY));
    if (scale.x == 0)
        return float4(sample0.rgb, 1);

    float y = (sample0.r - offset.x) * scale.x;
    float2 cbcr = (chroma.Sample(bilinear, min(uv, lastUV)).rg - offset.y) * scale.y;
    float2 rb = y + 2 * (1 - weights) * cbcr.yx;
    float g = (y - dot(weights, rb)) / (1 - weights.x - weights.y);
    return float4(rb.x, g, rb.y, 1);
}
