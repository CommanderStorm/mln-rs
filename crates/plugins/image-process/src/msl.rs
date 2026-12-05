//! The MSL of the passes' program.

use mln_plugin::MslSource;

pub(crate) const IMAGE_PROCESS: MslSource<'static> = MslSource {
    vertex_main_function: r"vertexMain",
    fragment_main_function: r"fragmentMain",
    source: r"
struct FragmentStage {
    float4 position [[position, invariant]];
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    return {
        .position = float4(float2(vertx.pos) * 2.0 - 1.0, 0.0, 1.0),
    };
}

static float process_vec4_at(float4 v, uint c) {
    if (c == 0u) return v.x;
    if (c == 1u) return v.y;
    if (c == 2u) return v.z;
    return v.w;
}

static float process_weight(device const ImageProcessUBO& process, uint i) {
    return process_vec4_at(process.weights[i / 4u], i % 4u);
}

static float process_ramp_at(device const ImageProcessUBO& process, uint i) {
    return process_vec4_at(process.ramp_at[i / 4u], i % 4u);
}

// A premultiplied color's straight RGB, white where it covers nothing.
static float3 process_unpremultiplied(float4 c) {
    if (c.a <= 0.0) {
        return float3(1.0);
    }
    return clamp(c.rgb / c.a, float3(0.0), float3(1.0));
}

// `c`'s color at coverage `a`.
static float4 process_with_coverage(float4 c, float a) {
    const float coverage = clamp(a, 0.0, 1.0);
    return float4(process_unpremultiplied(c) * coverage, coverage);
}

static float4 process_blur(
    device const ImageProcessUBO& process,
    texture2d<float, access::sample> image,
    sampler image_sampler,
    texture2d<float, access::sample> original,
    sampler original_sampler,
    float2 uv
) {
    const float2 step = process.step.xy;
    float4 sum = image.sample(image_sampler, uv, level(0.0)) * process_weight(process, 0u);
    const uint taps = uint(process.kernel_info.y);
    for (uint i = 0u; i < taps; i++) {
        const float offset = process_weight(process, 1u + 2u * i);
        const float w = process_weight(process, 2u + 2u * i);
        sum += (image.sample(image_sampler, uv + step * offset, level(0.0))
            + image.sample(image_sampler, uv - step * offset, level(0.0))) * w;
    }
    const uint mode = uint(process.kernel_info.z);
    if (mode == 1u) {
        const float4 o = original.sample(original_sampler, uv, level(0.0));
        const float4 s = clamp(o + (o - sum) * process.kernel_info.w, float4(0.0), float4(1.0));
        return float4(min(s.rgb, float3(s.a)), s.a);
    }
    if (mode == 2u) {
        const float4 o = original.sample(original_sampler, uv, level(0.0));
        return process_with_coverage(o, o.a - sum.a);
    }
    return sum;
}

static float4 process_convolve(
    device const ImageProcessUBO& process,
    texture2d<float, access::sample> image,
    sampler image_sampler,
    float2 uv
) {
    const int side = int(process.kernel_info.y);
    const int half_side = side / 2;
    float4 sum = float4(0.0);
    for (int y = 0; y < side; y++) {
        for (int x = 0; x < side; x++) {
            const float2 delta = float2(float(x - half_side), float(y - half_side)) * process.step.xy;
            sum += image.sample(image_sampler, uv + delta, level(0.0)) * process_weight(process, uint(y * side + x));
        }
    }
    const float4 s = clamp(sum, float4(0.0), float4(1.0));
    return float4(min(s.rgb, float3(s.a)), s.a);
}

static float4 process_morph(
    device const ImageProcessUBO& process,
    texture2d<float, access::sample> image,
    sampler image_sampler,
    float2 uv
) {
    const int reach = int(process.kernel_info.y);
    const bool erode = process.kernel_info.z > 0.5;
    const float2 axis = process.step.xy;
    float4 c = image.sample(image_sampler, uv, level(0.0));
    for (int i = 1; i <= reach; i++) {
        const float2 delta = axis * float(i);
        const float4 a = image.sample(image_sampler, uv + delta, level(0.0));
        const float4 b = image.sample(image_sampler, uv - delta, level(0.0));
        const float4 m = erode ? min(a, b) : max(a, b);
        c = erode ? min(c, m) : max(c, m);
    }
    return c;
}

static float process_bands(float x, float width, float fw) {
    const float w = max(fw, 0.0001);
    const float lo = x - w * 0.5;
    const float hi = x + w * 0.5;
    const float below_hi = floor(hi) * width + min(fract(hi), width);
    const float below_lo = floor(lo) * width + min(fract(lo), width);
    return clamp((below_hi - below_lo) / w, 0.0, 1.0);
}

static float4 process_ramp(device const ImageProcessUBO& process, float t) {
    const uint stops = uint(process.pass_info.w);
    float4 c = process.ramp_colors[0];
    for (uint i = 1u; i < stops; i++) {
        const float a = process_ramp_at(process, i - 1u);
        const float b = process_ramp_at(process, i);
        const float f = clamp((t - a) / max(b - a, 0.00001), 0.0, 1.0);
        if (t > a) {
            c = mix(process.ramp_colors[i - 1u], process.ramp_colors[i], f);
        }
    }
    return c;
}

// `c` put together with `o` as the combine's `mode` says.
static float4 process_combine(float4 c, float4 o, int mode) {
    switch (mode) {
        case 0: return c * o.a;
        case 1: return c * (1.0 - o.a);
        case 2: return max(c, o);
        case 3: return min(c, o);
        case 4: return o + c * (1.0 - o.a);
        default: return c + o * (1.0 - c.a);
    }
}

// A hash of an integer lattice point, repeating every 256 points.
static float process_lattice_hash(float2 p) {
    const float2 wrapped = p - floor(p * (1.0 / 256.0)) * 256.0;
    const uint2 q = uint2(wrapped) & uint2(255u);
    uint h = q.x * 374761393u + q.y * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return float(h & 65535u) / 65535.0;
}

static float process_corner(float2 i, float2 f, float2 o) {
    const float angle = process_lattice_hash(i + o) * 6.2831853;
    return dot(float2(cos(angle), sin(angle)), f - o);
}

// Gradient noise in roughly [-1, 1].
static float process_gradient_noise(float2 p) {
    const float2 i = floor(p);
    const float2 f = p - i;
    const float2 u = f * f * (3.0 - 2.0 * f);
    const float bottom = mix(process_corner(i, f, float2(0.0, 0.0)), process_corner(i, f, float2(1.0, 0.0)), u.x);
    const float top = mix(process_corner(i, f, float2(0.0, 1.0)), process_corner(i, f, float2(1.0, 1.0)), u.x);
    return mix(bottom, top, u.y) * 1.4142135;
}

float4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    const float2 uv = in.position.xy * process.pass_info.xy;
    const float2 screen_uv = uv;
    const float2 centred = (screen_uv - float2(0.5)) * (2.0 * process.view_info.xy);

    float4 c;
    const uint kernel_kind = uint(process.kernel_info.x);
    if (kernel_kind == 1u) {
        c = process_blur(process, image, image_sampler, original, original_sampler, uv);
    } else if (kernel_kind == 2u) {
        c = process_convolve(process, image, image_sampler, uv);
    } else if (kernel_kind == 3u) {
        c = process_morph(process, image, image_sampler, uv);
    } else if (kernel_kind == 4u) {
        c = image.sample(image_sampler, uv + process.step.zw, level(0.0));
    } else {
        c = image.sample(image_sampler, uv, level(0.0));
    }

    const float3 ndc = float3(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0, 1.0);
    const float3 wh = float3(
        dot(process.unproject[0].xyz, ndc),
        dot(process.unproject[1].xyz, ndc),
        dot(process.unproject[2].xyz, ndc)
    );
    const bool world_valid = wh.z > 0.000001;
    const float2 world = wh.xy / max(wh.z, 0.000001);

    const uint count = uint(process.pass_info.z);
    for (uint i = 0u; i < count; i++) {
        const uint at = 3u * i;
        const float4 a = process.ops[at];
        const float4 b = process.ops[at + 1u];
        const float4 d = process.ops[at + 2u];
        const uint kind = uint(a.x);
        if (kind == 1u) {
            const float edge = max(fwidth(c.a) * 0.5, process.view_info.z);
            const float alpha = (c.a <= 0.0 && a.y > 0.0) ? 0.0 : smoothstep(a.y - edge, a.y + edge, c.a);
            c = process_with_coverage(c, alpha);
        } else if (kind == 2u) {
            c = process_with_coverage(c, 1.0 - c.a);
        } else if (kind == 3u) {
            c = b * c.a;
        } else if (kind == 4u) {
            c *= a.y;
        } else if (kind == 5u) {
            const float3 rgb = process_unpremultiplied(c);
            const float lum = dot(rgb, float3(0.2126, 0.7152, 0.0722));
            c = float4(lum * c.a);
        } else if (kind == 6u) {
            c = process_ramp(process, c.a);
        } else if (kind == 7u) {
            const float x = c.a * a.y;
            const float covered = process_bands(x, a.z, fwidth(x));
            c = process_with_coverage(c, (c.a > 0.0 && a.y > 0.0) ? covered : 0.0);
        } else if (kind == 8u) {
            const float2 p = centred - d.xy;
            const float linear_val = dot(p, b.xy) + 0.5;
            const float radial_val = length(p) * b.z;
            c = process_with_coverage(c, a.y > 0.5 ? radial_val : linear_val);
        } else if (kind == 9u) {
            const float4 o = other.sample(other_sampler, uv, level(0.0));
            c = process_combine(c, o, int(a.y));
        } else if (kind == 10u) {
            const float2 p = world * a.w;
            const float footprint = max(length(dfdx(p)), length(dfdy(p)));
            const float weight = world_valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                const float coarse = process_gradient_noise(p + b.xy);
                const float fine = process_gradient_noise(p * 2.0 + b.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z));
            }
        } else if (kind == 11u) {
            const float2 p = world * a.w;
            const float footprint = max(length(dfdx(p)), length(dfdy(p)));
            const float weight = world_valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                const float coarse = process_gradient_noise(p + b.xy) + process_gradient_noise(p + d.xy);
                const float fine = process_gradient_noise(p * 2.0 + b.zw) + process_gradient_noise(p * 2.0 + d.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z) * 0.70710678);
            }
        } else if (kind == 12u) {
            const bool is_viewport = a.z > 0.5;
            const float2 p = (is_viewport ? (screen_uv * (2.0 * process.view_info.xy)) : world) * a.w;
            const float footprint = max(length(dfdx(p)), length(dfdy(p)));
            const bool valid = is_viewport || world_valid;
            const float weight = valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                float n = process_gradient_noise(p + b.xy);
                if (b.z > 0.5) {
                    n = (n + process_gradient_noise(p + d.xy)) * 0.70710678;
                }
                c = process_with_coverage(c, c.a + a.y * weight * n);
            }
        }
    }
    return c;
}
",
    fast_math: true,
};
