//! MSL shaders for `org.maplibre.gltf` (Metal backend).

pub(crate) const SOURCE: &str = r"
constant float GLTF_PI = 3.141592653589793;
constant float GLTF_GLOBE_RADIUS = 6371008.8;

static float gltf_srgb_to_linear_ch(float c) {
    const float x = clamp(c, 0.0, 1.0);
    return x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4);
}

static float3 gltf_srgb_to_linear(float3 c) {
    return float3(
        gltf_srgb_to_linear_ch(c.x),
        gltf_srgb_to_linear_ch(c.y),
        gltf_srgb_to_linear_ch(c.z)
    );
}

static float gltf_linear_to_srgb_ch(float c) {
    const float x = clamp(c, 0.0, 1.0);
    return x <= 0.0031308 ? x * 12.92 : 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

static float3 gltf_linear_to_srgb(float3 c) {
    return float3(
        gltf_linear_to_srgb_ch(c.x),
        gltf_linear_to_srgb_ch(c.y),
        gltf_linear_to_srgb_ch(c.z)
    );
}

static float3 gltf_rotate_to_enu(float3 v, float heading_rad, float pitch_rad, float roll_rad) {
    const float sr = sin(roll_rad);
    const float cr = cos(roll_rad);
    const float3 r = float3(v.x * cr - v.y * sr, v.x * sr + v.y * cr, v.z);

    const float sp = sin(pitch_rad);
    const float cp = cos(pitch_rad);
    const float3 p = float3(r.x, r.y * cp + r.z * sp, -r.y * sp + r.z * cp);

    const float sh = sin(heading_rad);
    const float ch = cos(heading_rad);
    const float east = -p.x * ch + p.z * sh;
    const float north = p.x * sh + p.z * ch;
    return float3(east, north, p.y);
}

struct FragmentStage {
    float4 position [[position, invariant]];
    float3 normal_esu;
    float2 uv;
    float4 color_lin;
    float3 light_dir;
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    device const GltfDrawableUBO& drawable = drawableVector[uboIndex];
    device const ProjectionUBO& projection = projectionVector[uboIndex];

#if defined(HAS_UNIFORM_u_heading)
    const float heading_deg = props.heading;
#else
    const float heading_deg = unpack_mix_float(vertx.heading, drawable.interp_a.x);
#endif
#if defined(HAS_UNIFORM_u_pitch)
    const float pitch_deg = props.pitch;
#else
    const float pitch_deg = unpack_mix_float(vertx.pitch, drawable.interp_a.y);
#endif
#if defined(HAS_UNIFORM_u_roll)
    const float roll_deg = props.roll;
#else
    const float roll_deg = unpack_mix_float(vertx.roll, drawable.interp_a.z);
#endif
#if defined(HAS_UNIFORM_u_scale)
    const float scale_val = props.scale;
#else
    const float scale_val = unpack_mix_float(vertx.scale, drawable.interp_a.w);
#endif
#if defined(HAS_UNIFORM_u_altitude)
    const float altitude_m = props.altitude;
#else
    const float altitude_m = unpack_mix_float(vertx.altitude, drawable.interp_b.x);
#endif
#if defined(HAS_UNIFORM_u_color)
    const float4 tint_premul = props.color;
#else
    const float4 tint_premul = unpack_mix_color(vertx.color, drawable.interp_b.y);
#endif

    if (scale_val <= 0.0) {
        return {
            .position = float4(0.0),
            .normal_esu = float3(0.0, 0.0, 1.0),
            .uv = float2(0.0),
            .color_lin = float4(0.0),
            .light_dir = props.light_dir.xyz,
        };
    }

    const float2 anchor = float2(vertx.anchor);
#if defined(TERRAIN)
    const float base_elev = vertx.ground_height + altitude_m;
#else
    const float base_elev = altitude_m;
#endif

    const float mercator_y = drawable.tile_scale.x + anchor.y * drawable.tile_scale.y;
    const float exp_y = exp(GLTF_PI * (1.0 - 2.0 * mercator_y));
    const float cos_lat = max((2.0 * exp_y) / (exp_y * exp_y + 1.0), 1e-6);
    const float tile_units_per_meter = drawable.tile_scale.z / cos_lat;

#if defined(PROJECTION_GLOBE)
    const float3 anchor_offset = projectToSphere(anchor + projection.translate, anchor, projection);
    const float3 up = normalize(projection.anchor.xyz + anchor_offset);
    const float3 east_raw = float3(up.z, 0.0, -up.x);
    const float east_len = length(east_raw);
    const float3 east = east_len > 1e-6 ? east_raw / east_len : float3(1.0, 0.0, 0.0);
    const float3 south = cross(east, up);
    const float3 north = -south;
    const float4 anchor_clip = interpolateProjectionFor3D(anchor, anchor_offset, base_elev, projection);
    const float3 light_globe = props.globe_light_dir.xyz;
    const float3 light_turned = float3(dot(light_globe, east), dot(light_globe, south), dot(light_globe, up));
    const float3 light_dir = normalize(mix(props.light_dir.xyz, light_turned, projection.projection_transition));
#else
    const float4 anchor_clip = projection.matrix * float4(anchor, base_elev, 1.0);
    const float3 light_dir = props.light_dir.xyz;
#endif

    float meters_per_unit = scale_val;
    if (props.scale_mode != 0) {
        const float persp = max(anchor_clip.w, 1e-4) / max(paintParams.camera_to_center_distance, 1e-4);
        const float flat_m_per_px = drawable.tile_scale.w / tile_units_per_meter;
#if defined(PROJECTION_GLOBE)
        const float globe_m_per_px = drawable.interp_b.z * GLTF_GLOBE_RADIUS;
        meters_per_unit = scale_val * mix(flat_m_per_px, globe_m_per_px, projection.projection_transition) * persp;
#else
        meters_per_unit = scale_val * flat_m_per_px * persp;
#endif
    }

    const float h_rad = heading_deg * (GLTF_PI / 180.0);
    const float p_rad = pitch_deg * (GLTF_PI / 180.0);
    const float r_rad = roll_deg * (GLTF_PI / 180.0);

    const float3 enu_m = gltf_rotate_to_enu(vertx.pos, h_rad, p_rad, r_rad) * meters_per_unit;
    const float3 normal_enu = gltf_rotate_to_enu(vertx.normal, h_rad, p_rad, r_rad);

    const float2 tile_pos = anchor + float2(enu_m.x * tile_units_per_meter, -enu_m.y * tile_units_per_meter);
    const float elev_m = base_elev + enu_m.z;

    float4 position;
#if defined(PROJECTION_GLOBE)
    const float3 sphere_offset = anchor_offset + (east * enu_m.x + north * enu_m.y + up * elev_m) / GLTF_GLOBE_RADIUS;
    const float4 globe_pos = projection.matrix * float4(sphere_offset, 1.0);
    if (projection.projection_transition > 0.999) {
        position = globe_pos;
    } else {
        const float4 flat_pos = projection.fallback_matrix * float4(tile_pos, elev_m, 1.0);
        position = mix(flat_pos, globe_pos, projection.projection_transition);
    }
#else
    position = projection.matrix * float4(tile_pos, elev_m, 1.0);
#endif

    const float3 tint_srgb = tint_premul.a > 0.0 ? clamp(tint_premul.rgb / tint_premul.a, float3(0.0), float3(1.0)) : float3(1.0);
    const float3 tint_lin = gltf_srgb_to_linear(tint_srgb);

    return {
        .position = position,
        .normal_esu = float3(normal_enu.x, -normal_enu.y, normal_enu.z),
        .uv = vertx.texcoord,
        .color_lin = float4(vertx.vertex_color.rgb * tint_lin, vertx.vertex_color.a * tint_premul.a),
        .light_dir = light_dir,
    };
}

half4 fragment fragmentMain(FragmentStage in [[stage_in]], bool front_facing [[front_facing]] MLN_FRAGMENT_BINDINGS) {
    device const GltfDrawableUBO& drawable = drawableVector[uboIndex];

    float3 base_rgb = drawable.base_color_factor.rgb * in.color_lin.rgb;
    float base_alpha = drawable.base_color_factor.a * in.color_lin.a;

    const float4 texel = base_color.sample(base_color_sampler, in.uv);
    if (drawable.has_texture != 0) {
        const float3 tex_srgb = texel.a > 0.0 ? clamp(texel.rgb / texel.a, float3(0.0), float3(1.0)) : float3(0.0);
        base_rgb *= gltf_srgb_to_linear(tex_srgb);
        base_alpha *= texel.a;
    }

    if (drawable.alpha_mode == 1 && base_alpha < drawable.emissive_and_cutoff.w) {
        discard_fragment();
    }

    const float mat_alpha = drawable.alpha_mode == 2 ? base_alpha : 1.0;
    const float final_alpha = clamp(mat_alpha * props.globe_light_dir.w, 0.0, 1.0);

    float3 lit_lin = base_rgb;
    if (drawable.unlit == 0) {
        float3 n = normalize(in.normal_esu);
        if (!front_facing) {
            n = -n;
        }
        const float intensity = props.light_dir.w;
        const float ndotl = max(dot(n, normalize(in.light_dir)), 0.0);
        const float hemi = mix(0.28, 0.42, clamp(n.z * 0.5 + 0.5, 0.0, 1.0));
        const float ambient = hemi * (1.0 - 0.5 * intensity);
        const float direct = ndotl * (0.35 + 0.95 * intensity);
        lit_lin = base_rgb * (float3(ambient) + props.light_color.rgb * direct) + drawable.emissive_and_cutoff.xyz;
    }

    const float3 out_srgb = gltf_linear_to_srgb(lit_lin);
    return half4(float4(out_srgb * final_alpha, final_alpha));
}
";
