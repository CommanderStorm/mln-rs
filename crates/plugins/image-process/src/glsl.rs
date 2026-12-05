//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the passes'
//! program.

use mln_plugin::{GlslEsSource, GlslSource};

/// Every value at `highp`, the textures too: a scratch pass's are half
/// floats.
const HIGHP_SAMPLERS: &[&str] = &["image", "other", "original"];

pub(crate) const IMAGE_PROCESS: GlslSource<'static> = GlslSource {
    vertex: r"
void main() {
    gl_Position = vec4(vec2(a_pos) * 2.0 - 1.0, 0.0, 1.0);
}
",
    fragment: r"
#ifdef MLN_GL
const highp float PROCESS_Y_SIGN = -1.0;
#else
const highp float PROCESS_Y_SIGN = 1.0;
#endif

highp float process_vec4_at(highp vec4 v, int c) {
    if (c == 0) return v.x;
    if (c == 1) return v.y;
    if (c == 2) return v.z;
    return v.w;
}

highp float process_weight(int i) {
    return process_vec4_at(process.weights[i / 4], i % 4);
}

highp float process_ramp_at(int i) {
    return process_vec4_at(process.ramp_at[i / 4], i % 4);
}

highp vec4 process_sample(highp vec2 uv) {
    return textureLod(u_image, uv, 0.0);
}

// A premultiplied color's straight RGB, white where it covers nothing.
highp vec3 process_unpremultiplied(highp vec4 c) {
    if (c.a <= 0.0) {
        return vec3(1.0);
    }
    return clamp(c.rgb / c.a, vec3(0.0), vec3(1.0));
}

// `c`'s color at coverage `a`.
highp vec4 process_with_coverage(highp vec4 c, highp float a) {
    highp float coverage = clamp(a, 0.0, 1.0);
    return vec4(process_unpremultiplied(c) * coverage, coverage);
}

highp vec4 process_blur(highp vec2 uv) {
    highp vec2 step_uv = process.step.xy;
    highp vec4 sum = process_sample(uv) * process_weight(0);
    int taps = int(process.kernel_info.y);
    for (int i = 0; i < taps; i++) {
        highp float offset = process_weight(1 + 2 * i);
        highp float w = process_weight(2 + 2 * i);
        sum += (process_sample(uv + step_uv * offset) + process_sample(uv - step_uv * offset)) * w;
    }
    int mode = int(process.kernel_info.z);
    if (mode == 1) {
        highp vec4 o = textureLod(u_original, uv, 0.0);
        highp vec4 s = clamp(o + (o - sum) * process.kernel_info.w, vec4(0.0), vec4(1.0));
        return vec4(min(s.rgb, vec3(s.a)), s.a);
    }
    if (mode == 2) {
        highp vec4 o = textureLod(u_original, uv, 0.0);
        return process_with_coverage(o, o.a - sum.a);
    }
    return sum;
}

highp vec4 process_convolve(highp vec2 uv) {
    int side = int(process.kernel_info.y);
    int half_side = side / 2;
    highp vec2 step_uv = vec2(process.step.x, process.step.y * PROCESS_Y_SIGN);
    highp vec4 sum = vec4(0.0);
    for (int y = 0; y < side; y++) {
        for (int x = 0; x < side; x++) {
            highp vec2 delta = vec2(float(x - half_side), float(y - half_side)) * step_uv;
            sum += process_sample(uv + delta) * process_weight(y * side + x);
        }
    }
    highp vec4 s = clamp(sum, vec4(0.0), vec4(1.0));
    return vec4(min(s.rgb, vec3(s.a)), s.a);
}

highp vec4 process_morph(highp vec2 uv) {
    int reach = int(process.kernel_info.y);
    bool erode = process.kernel_info.z > 0.5;
    highp vec2 axis = process.step.xy;
    highp vec4 c = process_sample(uv);
    for (int i = 1; i <= reach; i++) {
        highp vec2 delta = axis * float(i);
        highp vec4 a = process_sample(uv + delta);
        highp vec4 b = process_sample(uv - delta);
        highp vec4 m = erode ? min(a, b) : max(a, b);
        c = erode ? min(c, m) : max(c, m);
    }
    return c;
}

highp float process_bands(highp float x, highp float width, highp float fw) {
    highp float w = max(fw, 0.0001);
    highp float lo = x - w * 0.5;
    highp float hi = x + w * 0.5;
    highp float below_hi = floor(hi) * width + min(fract(hi), width);
    highp float below_lo = floor(lo) * width + min(fract(lo), width);
    return clamp((below_hi - below_lo) / w, 0.0, 1.0);
}

highp vec4 process_ramp(highp float t) {
    int stops = int(process.pass_info.w);
    highp vec4 c = process.ramp_colors[0];
    for (int i = 1; i < stops; i++) {
        highp float a = process_ramp_at(i - 1);
        highp float b = process_ramp_at(i);
        highp float f = clamp((t - a) / max(b - a, 0.00001), 0.0, 1.0);
        if (t > a) {
            c = mix(process.ramp_colors[i - 1], process.ramp_colors[i], f);
        }
    }
    return c;
}

// `c` put together with `o` as the combine's `mode` says.
highp vec4 process_combine(highp vec4 c, highp vec4 o, int mode) {
    if (mode == 0) {
        return c * o.a;
    } else if (mode == 1) {
        return c * (1.0 - o.a);
    } else if (mode == 2) {
        return max(c, o);
    } else if (mode == 3) {
        return min(c, o);
    } else if (mode == 4) {
        return o + c * (1.0 - o.a);
    }
    return c + o * (1.0 - c.a);
}

// A hash of an integer lattice point, repeating every 256 points.
highp float process_lattice_hash(highp vec2 p) {
    highp vec2 wrapped = p - floor(p * (1.0 / 256.0)) * 256.0;
    highp uvec2 q = uvec2(wrapped) & uvec2(255u);
    highp uint h = q.x * 374761393u + q.y * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return float(h & 65535u) / 65535.0;
}

highp float process_corner(highp vec2 i, highp vec2 f, highp vec2 o) {
    highp float angle = process_lattice_hash(i + o) * 6.2831853;
    return dot(vec2(cos(angle), sin(angle)), f - o);
}

// Gradient noise in roughly [-1, 1].
highp float process_gradient_noise(highp vec2 p) {
    highp vec2 i = floor(p);
    highp vec2 f = p - i;
    highp vec2 u = f * f * (3.0 - 2.0 * f);
    highp float bottom = mix(process_corner(i, f, vec2(0.0, 0.0)), process_corner(i, f, vec2(1.0, 0.0)), u.x);
    highp float top = mix(process_corner(i, f, vec2(0.0, 1.0)), process_corner(i, f, vec2(1.0, 1.0)), u.x);
    return mix(bottom, top, u.y) * 1.4142135;
}

void main() {
    highp vec2 uv = gl_FragCoord.xy * process.pass_info.xy;
#ifdef MLN_GL
    highp vec2 screen_uv = vec2(uv.x, 1.0 - uv.y);
#else
    highp vec2 screen_uv = uv;
#endif
    highp vec2 centred = (screen_uv - vec2(0.5)) * (2.0 * process.view_info.xy);

    highp vec4 c;
    int kernel_kind = int(process.kernel_info.x);
    if (kernel_kind == 1) {
        c = process_blur(uv);
    } else if (kernel_kind == 2) {
        c = process_convolve(uv);
    } else if (kernel_kind == 3) {
        c = process_morph(uv);
    } else if (kernel_kind == 4) {
        c = process_sample(uv + vec2(process.step.z, process.step.w * PROCESS_Y_SIGN));
    } else {
        c = process_sample(uv);
    }

    highp vec3 ndc = vec3(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0, 1.0);
    highp vec3 wh = vec3(
        dot(process.unproject[0].xyz, ndc),
        dot(process.unproject[1].xyz, ndc),
        dot(process.unproject[2].xyz, ndc)
    );
    bool world_valid = wh.z > 0.000001;
    highp vec2 world = wh.xy / max(wh.z, 0.000001);

    int count = int(process.pass_info.z);
    for (int i = 0; i < count; i++) {
        int at = 3 * i;
        highp vec4 a = process.ops[at];
        highp vec4 b = process.ops[at + 1];
        highp vec4 d = process.ops[at + 2];
        int kind = int(a.x);
        if (kind == 1) {
            highp float edge = max(fwidth(c.a) * 0.5, process.view_info.z);
            highp float alpha = (c.a <= 0.0 && a.y > 0.0) ? 0.0 : smoothstep(a.y - edge, a.y + edge, c.a);
            c = process_with_coverage(c, alpha);
        } else if (kind == 2) {
            c = process_with_coverage(c, 1.0 - c.a);
        } else if (kind == 3) {
            c = b * c.a;
        } else if (kind == 4) {
            c *= a.y;
        } else if (kind == 5) {
            highp vec3 rgb = process_unpremultiplied(c);
            highp float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
            c = vec4(lum * c.a);
        } else if (kind == 6) {
            c = process_ramp(c.a);
        } else if (kind == 7) {
            highp float x = c.a * a.y;
            highp float covered = process_bands(x, a.z, fwidth(x));
            c = process_with_coverage(c, (c.a > 0.0 && a.y > 0.0) ? covered : 0.0);
        } else if (kind == 8) {
            highp vec2 p = centred - d.xy;
            highp float linear_val = dot(p, b.xy) + 0.5;
            highp float radial_val = length(p) * b.z;
            c = process_with_coverage(c, a.y > 0.5 ? radial_val : linear_val);
        } else if (kind == 9) {
            highp vec4 o = textureLod(u_other, uv, 0.0);
            c = process_combine(c, o, int(a.y));
        } else if (kind == 10) {
            highp vec2 p = world * a.w;
            highp float footprint = max(length(dFdx(p)), length(dFdy(p)));
            highp float weight = world_valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                highp float coarse = process_gradient_noise(p + b.xy);
                highp float fine = process_gradient_noise(p * 2.0 + b.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z));
            }
        } else if (kind == 11) {
            highp vec2 p = world * a.w;
            highp float footprint = max(length(dFdx(p)), length(dFdy(p)));
            highp float weight = world_valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                highp float coarse = process_gradient_noise(p + b.xy) + process_gradient_noise(p + d.xy);
                highp float fine = process_gradient_noise(p * 2.0 + b.zw) + process_gradient_noise(p * 2.0 + d.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z) * 0.70710678);
            }
        } else if (kind == 12) {
            bool is_viewport = a.z > 0.5;
            highp vec2 p = (is_viewport ? (screen_uv * (2.0 * process.view_info.xy)) : world) * a.w;
            highp float footprint = max(length(dFdx(p)), length(dFdy(p)));
            bool valid = is_viewport || world_valid;
            highp float weight = valid ? (1.0 - smoothstep(0.5, 1.0, footprint)) : 0.0;
            if (weight > 0.0) {
                highp float n = process_gradient_noise(p + b.xy);
                if (b.z > 0.5) {
                    n = (n + process_gradient_noise(p + d.xy)) * 0.70710678;
                }
                c = process_with_coverage(c, c.a + a.y * weight * n);
            }
        }
    }
    fragColor = c;
}
",
};

pub(crate) const IMAGE_PROCESS_ES: GlslEsSource<'static> = GlslEsSource {
    vertex: IMAGE_PROCESS.vertex,
    fragment: IMAGE_PROCESS.fragment,
    member_precisions: &[],
    attribute_precisions: &[],
    highp_samplers: HIGHP_SAMPLERS,
};
