// The glass backdrop blur (src/glass_metal.rs). Compiled at run time from this source.
// Every texture is premultiplied BGRA8, addressed in pixels.

#include <metal_stdlib>
using namespace metal;

struct VertexOut {
    float4 position [[position]];
};

// One triangle that covers the viewport; the scissor and the viewport choose the pixels.
vertex VertexOut glass_vertex(uint vid [[vertex_id]]) {
    float2 p = float2(float((vid << 1) & 2), float(vid & 2));
    VertexOut out;
    out.position = float4(p * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

constexpr sampler pixels(filter::linear, address::clamp_to_edge, coord::pixel);

float4 at(texture2d<float> t, float2 p, float2 extent) {
    return t.sample(pixels, clamp(p, float2(0.5), extent - 0.5));
}

struct DownUniforms {
    float2 src_extent;
    float factor;
    float pad;
};

// A box filter over the `factor × factor` source block of this pixel, read two by two through
// bilinear taps.
fragment float4 glass_down(VertexOut in [[stage_in]],
                           texture2d<float> src [[texture(0)]],
                           constant DownUniforms &u [[buffer(0)]]) {
    float2 base = floor(in.position.xy) * u.factor;
    if (u.factor < 2.0) {
        return at(src, base + 0.5, u.src_extent);
    }
    int n = int(u.factor * 0.5);
    float4 sum = float4(0.0);
    for (int y = 0; y < n; y++) {
        for (int x = 0; x < n; x++) {
            sum += at(src, base + float2(x, y) * 2.0 + 1.0, u.src_extent);
        }
    }
    return sum / float(n * n);
}

struct BlurUniforms {
    float2 dir;
    float2 extent;
    int radius;
    int pad;
    float2 pad2;
};

// One direction of the Gaussian. The weights are the CPU's, normalised (`weights[|i|]`), so
// every GPU sums the same numbers; nothing here calls a transcendental.
fragment float4 glass_blur(VertexOut in [[stage_in]],
                           texture2d<float> src [[texture(0)]],
                           constant BlurUniforms &u [[buffer(0)]],
                           constant float *weights [[buffer(1)]]) {
    float2 p = in.position.xy;
    float4 sum = float4(0.0);
    for (int i = -u.radius; i <= u.radius; i++) {
        sum += at(src, p + u.dir * float(i), u.extent) * weights[abs(i)];
    }
    return sum;
}

struct CompositeUniforms {
    float4 rect;     // the surface: x, y, width, height (device pixels)
    float4 radii;    // top-left, top-right, bottom-right, bottom-left
    float4 tint;     // premultiplied
    float4 edge;     // premultiplied
    float2 capture_origin;
    float2 small_extent;
    float2 copy_extent;
    float factor;
    float saturate;
    float edge_w;
    float opacity;
    float2 pad;
};

// Signed distance to a rounded rectangle (negative inside).
float rounded_rect(float2 p, float4 rect, float4 radii) {
    float2 half_size = rect.zw * 0.5;
    float2 d = p - (rect.xy + half_size);
    float r = d.x < 0.0 ? (d.y < 0.0 ? radii.x : radii.w) : (d.y < 0.0 ? radii.y : radii.z);
    r = min(r, min(half_size.x, half_size.y));
    float2 q = abs(d) - half_size + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

// The glass in this pixel over `backdrop`: tint, then the top edge (`inset 0 edge_w 0`).
float4 glass(float2 p, float4 backdrop, float4 tint, constant CompositeUniforms &u, thread float &cover) {
    cover = saturate(0.5 - rounded_rect(p, u.rect, u.radii));
    float4 below = float4(u.rect.x, u.rect.y + u.edge_w, u.rect.z, u.rect.w);
    float lit = cover * (1.0 - saturate(0.5 - rounded_rect(p, below, u.radii)));
    float4 g = tint + backdrop * (1.0 - tint.a);
    float4 e = u.edge * lit;
    return e + g * (1.0 - e.a);
}

fragment float4 glass_composite(VertexOut in [[stage_in]],
                                texture2d<float> copy [[texture(0)]],
                                texture2d<float> small [[texture(1)]],
                                constant CompositeUniforms &u [[buffer(0)]]) {
    float2 p = in.position.xy;
    float2 local = p - u.capture_origin;
    float4 original = at(copy, local, u.copy_extent);
    float4 b = at(small, local / u.factor, u.small_extent);
    float luma = dot(b.rgb, float3(0.2126, 0.7152, 0.0722));
    b.rgb = clamp(mix(float3(luma), b.rgb, u.saturate), 0.0, b.a);
    float cover;
    float4 g = glass(p, b, u.tint, u, cover);
    return mix(original, g, cover * u.opacity);
}

// The drawable cannot be read: the tint (the fallback) and the edge, blended over it.
fragment float4 glass_fill(VertexOut in [[stage_in]],
                           constant CompositeUniforms &u [[buffer(0)]]) {
    float cover;
    float4 g = glass(in.position.xy, float4(0.0), u.tint, u, cover);
    return g * (cover * u.opacity);
}
