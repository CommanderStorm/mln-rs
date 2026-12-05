//! The WGSL of the passes' program.

use mln_plugin::WgslSource;

pub(crate) const IMAGE_PROCESS: WgslSource<'static> = WgslSource {
    vertex: r"
@vertex
fn main(in: VertexInput) -> @builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(in.pos) * 2.0 - 1.0, 0.0, 1.0);
}
",
    fragment: r"
fn process_vec4_at(v: vec4<f32>, c: u32) -> f32 {
    if (c == 0u) { return v.x; }
    if (c == 1u) { return v.y; }
    if (c == 2u) { return v.z; }
    return v.w;
}

fn process_weight(i: u32) -> f32 {
    return process_vec4_at(process.weights[i / 4u], i % 4u);
}

fn process_ramp_at(i: u32) -> f32 {
    return process_vec4_at(process.ramp_at[i / 4u], i % 4u);
}

fn process_sample(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(image, image_sampler, uv, 0.0);
}

// A premultiplied color's straight RGB, white where it covers nothing.
fn process_unpremultiplied(c: vec4<f32>) -> vec3<f32> {
    if (c.a <= 0.0) {
        return vec3<f32>(1.0);
    }
    return clamp(c.rgb / c.a, vec3<f32>(0.0), vec3<f32>(1.0));
}

// `c`'s color at coverage `a`.
fn process_with_coverage(c: vec4<f32>, a: f32) -> vec4<f32> {
    let coverage = clamp(a, 0.0, 1.0);
    return vec4<f32>(process_unpremultiplied(c) * coverage, coverage);
}

fn process_blur(uv: vec2<f32>) -> vec4<f32> {
    let step = process.step.xy;
    var sum = process_sample(uv) * process_weight(0u);
    let taps = u32(process.kernel_info.y);
    for (var i = 0u; i < taps; i++) {
        let offset = process_weight(1u + 2u * i);
        let w = process_weight(2u + 2u * i);
        sum += (process_sample(uv + step * offset) + process_sample(uv - step * offset)) * w;
    }
    let mode = u32(process.kernel_info.z);
    if (mode == 1u) {
        let o = textureSampleLevel(original, original_sampler, uv, 0.0);
        let s = clamp(o + (o - sum) * process.kernel_info.w, vec4<f32>(0.0), vec4<f32>(1.0));
        return vec4<f32>(min(s.rgb, vec3<f32>(s.a)), s.a);
    }
    if (mode == 2u) {
        let o = textureSampleLevel(original, original_sampler, uv, 0.0);
        return process_with_coverage(o, o.a - sum.a);
    }
    return sum;
}

fn process_convolve(uv: vec2<f32>) -> vec4<f32> {
    let side = i32(process.kernel_info.y);
    let half_side = side / 2;
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < side; y++) {
        for (var x = 0; x < side; x++) {
            let delta = vec2<f32>(f32(x - half_side), f32(y - half_side)) * process.step.xy;
            sum += process_sample(uv + delta) * process_weight(u32(y * side + x));
        }
    }
    let s = clamp(sum, vec4<f32>(0.0), vec4<f32>(1.0));
    return vec4<f32>(min(s.rgb, vec3<f32>(s.a)), s.a);
}

fn process_morph(uv: vec2<f32>) -> vec4<f32> {
    let reach = i32(process.kernel_info.y);
    let erode = process.kernel_info.z > 0.5;
    let axis = process.step.xy;
    var c = process_sample(uv);
    for (var i = 1; i <= reach; i++) {
        let delta = axis * f32(i);
        let a = process_sample(uv + delta);
        let b = process_sample(uv - delta);
        let m = select(max(a, b), min(a, b), erode);
        c = select(max(c, m), min(c, m), erode);
    }
    return c;
}

fn process_bands(x: f32, width: f32, fw: f32) -> f32 {
    let w = max(fw, 0.0001);
    let lo = x - w * 0.5;
    let hi = x + w * 0.5;
    let below_hi = floor(hi) * width + min(fract(hi), width);
    let below_lo = floor(lo) * width + min(fract(lo), width);
    return clamp((below_hi - below_lo) / w, 0.0, 1.0);
}

fn process_ramp(t: f32) -> vec4<f32> {
    let stops = u32(process.pass_info.w);
    var c = process.ramp_colors[0];
    for (var i = 1u; i < stops; i++) {
        let a = process_ramp_at(i - 1u);
        let b = process_ramp_at(i);
        let f = clamp((t - a) / max(b - a, 0.00001), 0.0, 1.0);
        c = select(c, mix(process.ramp_colors[i - 1u], process.ramp_colors[i], f), t > a);
    }
    return c;
}

// `c` put together with `o` as the combine's `mode` says.
fn process_combine(c: vec4<f32>, o: vec4<f32>, mode: u32) -> vec4<f32> {
    switch mode {
        case 0u: { return c * o.a; }
        case 1u: { return c * (1.0 - o.a); }
        case 2u: { return max(c, o); }
        case 3u: { return min(c, o); }
        case 4u: { return o + c * (1.0 - o.a); }
        default: { return c + o * (1.0 - c.a); }
    }
}

// A hash of an integer lattice point, repeating every 256 points.
fn process_lattice_hash(p: vec2<f32>) -> f32 {
    let wrapped = p - floor(p * (1.0 / 256.0)) * 256.0;
    let q = vec2<u32>(wrapped) & vec2<u32>(255u);
    var h = q.x * 374761393u + q.y * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 65535u) / 65535.0;
}

fn process_corner(i: vec2<f32>, f: vec2<f32>, o: vec2<f32>) -> f32 {
    let angle = process_lattice_hash(i + o) * 6.2831853;
    return dot(vec2<f32>(cos(angle), sin(angle)), f - o);
}

// Gradient noise in roughly [-1, 1].
fn process_gradient_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let bottom = mix(process_corner(i, f, vec2<f32>(0.0, 0.0)), process_corner(i, f, vec2<f32>(1.0, 0.0)), u.x);
    let top = mix(process_corner(i, f, vec2<f32>(0.0, 1.0)), process_corner(i, f, vec2<f32>(1.0, 1.0)), u.x);
    return mix(bottom, top, u.y) * 1.4142135;
}

@fragment
fn main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy * process.pass_info.xy;
    let screen_uv = uv;
    let centred = (screen_uv - vec2<f32>(0.5)) * (2.0 * process.view_info.xy);

    var c: vec4<f32>;
    let kernel_kind = u32(process.kernel_info.x);
    if (kernel_kind == 1u) {
        c = process_blur(uv);
    } else if (kernel_kind == 2u) {
        c = process_convolve(uv);
    } else if (kernel_kind == 3u) {
        c = process_morph(uv);
    } else if (kernel_kind == 4u) {
        c = process_sample(uv + process.step.zw);
    } else {
        c = process_sample(uv);
    }

    let ndc = vec3<f32>(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0, 1.0);
    let wh = vec3<f32>(
        dot(process.unproject[0].xyz, ndc),
        dot(process.unproject[1].xyz, ndc),
        dot(process.unproject[2].xyz, ndc),
    );
    let world_valid = wh.z > 0.000001;
    let world = wh.xy / max(wh.z, 0.000001);

    let count = u32(process.pass_info.z);
    for (var i = 0u; i < count; i++) {
        let at = 3u * i;
        let a = process.ops[at];
        let b = process.ops[at + 1u];
        let d = process.ops[at + 2u];
        let kind = u32(a.x);
        if (kind == 1u) {
            let edge = max(fwidth(c.a) * 0.5, process.view_info.z);
            let alpha = select(smoothstep(a.y - edge, a.y + edge, c.a), 0.0, c.a <= 0.0 && a.y > 0.0);
            c = process_with_coverage(c, alpha);
        } else if (kind == 2u) {
            c = process_with_coverage(c, 1.0 - c.a);
        } else if (kind == 3u) {
            c = b * c.a;
        } else if (kind == 4u) {
            c *= a.y;
        } else if (kind == 5u) {
            let rgb = process_unpremultiplied(c);
            let lum = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            c = vec4<f32>(lum * c.a);
        } else if (kind == 6u) {
            c = process_ramp(c.a);
        } else if (kind == 7u) {
            let x = c.a * a.y;
            let covered = process_bands(x, a.z, fwidth(x));
            c = process_with_coverage(c, select(0.0, covered, c.a > 0.0 && a.y > 0.0));
        } else if (kind == 8u) {
            let p = centred - d.xy;
            let linear_val = dot(p, b.xy) + 0.5;
            let radial_val = length(p) * b.z;
            c = process_with_coverage(c, select(linear_val, radial_val, a.y > 0.5));
        } else if (kind == 9u) {
            let o = textureSampleLevel(other, other_sampler, uv, 0.0);
            c = process_combine(c, o, u32(a.y));
        } else if (kind == 10u) {
            let p = world * a.w;
            let footprint = max(length(dpdx(p)), length(dpdy(p)));
            let weight = select(0.0, 1.0 - smoothstep(0.5, 1.0, footprint), world_valid);
            if (weight > 0.0) {
                let coarse = process_gradient_noise(p + b.xy);
                let fine = process_gradient_noise(p * 2.0 + b.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z));
            }
        } else if (kind == 11u) {
            let p = world * a.w;
            let footprint = max(length(dpdx(p)), length(dpdy(p)));
            let weight = select(0.0, 1.0 - smoothstep(0.5, 1.0, footprint), world_valid);
            if (weight > 0.0) {
                let coarse = process_gradient_noise(p + b.xy) + process_gradient_noise(p + d.xy);
                let fine = process_gradient_noise(p * 2.0 + b.zw) + process_gradient_noise(p * 2.0 + d.zw);
                c = process_with_coverage(c, c.a + a.y * weight * mix(coarse, fine, a.z) * 0.70710678);
            }
        } else if (kind == 12u) {
            let is_viewport = a.z > 0.5;
            let p = select(world, screen_uv * (2.0 * process.view_info.xy), is_viewport) * a.w;
            let footprint = max(length(dpdx(p)), length(dpdy(p)));
            let valid = is_viewport || world_valid;
            let weight = select(0.0, 1.0 - smoothstep(0.5, 1.0, footprint), valid);
            if (weight > 0.0) {
                var n = process_gradient_noise(p + b.xy);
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
    prelude: "",
};
