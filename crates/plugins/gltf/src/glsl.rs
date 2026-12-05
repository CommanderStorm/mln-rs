//! GLSL 450 and GLSL ES 3.00 shaders for `org.maplibre.gltf`
//! (Vulkan, D3D12, OpenGL, OpenGL ES, and WebGL2 backends).

pub(crate) const VERTEX: &str = r"
const highp float GLTF_PI = 3.141592653589793;
const highp float GLTF_GLOBE_RADIUS = 6371008.8;

highp float gltf_srgb_to_linear_ch(highp float c) {
    highp float x = clamp(c, 0.0, 1.0);
    return x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4);
}

highp vec3 gltf_srgb_to_linear(highp vec3 c) {
    return vec3(
        gltf_srgb_to_linear_ch(c.x),
        gltf_srgb_to_linear_ch(c.y),
        gltf_srgb_to_linear_ch(c.z)
    );
}

highp vec3 gltf_rotate_to_enu(highp vec3 v, highp float heading_rad, highp float pitch_rad, highp float roll_rad) {
    highp float sr = sin(roll_rad);
    highp float cr = cos(roll_rad);
    highp vec3 r = vec3(v.x * cr - v.y * sr, v.x * sr + v.y * cr, v.z);

    highp float sp = sin(pitch_rad);
    highp float cp = cos(pitch_rad);
    highp vec3 p = vec3(r.x, r.y * cp + r.z * sp, -r.y * sp + r.z * cp);

    highp float sh = sin(heading_rad);
    highp float ch = cos(heading_rad);
    highp float east = -p.x * ch + p.z * sh;
    highp float north = p.x * sh + p.z * ch;
    return vec3(east, north, p.y);
}

MLN_LOC(0) out highp vec3 v_normal_esu;
MLN_LOC(1) out highp vec2 v_uv;
MLN_LOC(2) out highp vec4 v_color_lin;
MLN_LOC(3) out highp vec3 v_light_dir;

void main() {
#if defined(HAS_UNIFORM_u_heading)
    highp float heading_deg = props.heading;
#else
    highp float heading_deg = unpack_mix_float(a_heading, MLN_ELEM(drawableVector).interp_a.x);
#endif
#if defined(HAS_UNIFORM_u_pitch)
    highp float pitch_deg = props.pitch;
#else
    highp float pitch_deg = unpack_mix_float(a_pitch, MLN_ELEM(drawableVector).interp_a.y);
#endif
#if defined(HAS_UNIFORM_u_roll)
    highp float roll_deg = props.roll;
#else
    highp float roll_deg = unpack_mix_float(a_roll, MLN_ELEM(drawableVector).interp_a.z);
#endif
#if defined(HAS_UNIFORM_u_scale)
    highp float scale_val = props.scale;
#else
    highp float scale_val = unpack_mix_float(a_scale, MLN_ELEM(drawableVector).interp_a.w);
#endif
#if defined(HAS_UNIFORM_u_altitude)
    highp float altitude_m = props.altitude;
#else
    highp float altitude_m = unpack_mix_float(a_altitude, MLN_ELEM(drawableVector).interp_b.x);
#endif
#if defined(HAS_UNIFORM_u_color)
    highp vec4 tint_premul = props.color;
#else
    highp vec4 tint_premul = unpack_mix_color(a_color, MLN_ELEM(drawableVector).interp_b.y);
#endif

    if (scale_val <= 0.0) {
        gl_Position = vec4(0.0);
        v_normal_esu = vec3(0.0, 0.0, 1.0);
        v_uv = vec2(0.0);
        v_color_lin = vec4(0.0);
        v_light_dir = props.light_dir.xyz;
        return;
    }

    highp vec2 anchor = vec2(a_anchor);
#ifdef TERRAIN
    highp float base_elev = a_ground_height + altitude_m;
#else
    highp float base_elev = altitude_m;
#endif

    highp vec4 tile_scale = MLN_ELEM(drawableVector).tile_scale;
    highp float mercator_y = tile_scale.x + anchor.y * tile_scale.y;
    highp float exp_y = exp(GLTF_PI * (1.0 - 2.0 * mercator_y));
    highp float cos_lat = max((2.0 * exp_y) / (exp_y * exp_y + 1.0), 1e-6);
    highp float tile_units_per_meter = tile_scale.z / cos_lat;

#ifdef PROJECTION_GLOBE
    highp vec3 anchor_offset = projectToSphere(anchor + MLN_PROJECTION.translate, anchor);
    highp vec3 up = normalize(MLN_PROJECTION.anchor.xyz + anchor_offset);
    highp vec3 east_raw = vec3(up.z, 0.0, -up.x);
    highp float east_len = length(east_raw);
    highp vec3 east = east_len > 1e-6 ? east_raw / east_len : vec3(1.0, 0.0, 0.0);
    highp vec3 south = cross(east, up);
    highp vec3 north = -south;
    highp vec4 anchor_globe = MLN_PROJECTION.matrix * vec4(anchor_offset + up * (base_elev / GLTF_GLOBE_RADIUS), 1.0);
    highp vec4 anchor_clip = MLN_PROJECTION.projection_transition > 0.999
        ? anchor_globe
        : mix(MLN_PROJECTION.fallback_matrix * vec4(anchor, base_elev, 1.0), anchor_globe, MLN_PROJECTION.projection_transition);
    highp vec3 light_globe = props.globe_light_dir.xyz;
    highp vec3 light_turned = vec3(dot(light_globe, east), dot(light_globe, south), dot(light_globe, up));
    highp vec3 light_dir = normalize(mix(props.light_dir.xyz, light_turned, MLN_PROJECTION.projection_transition));
#else
    highp vec4 anchor_clip = MLN_PROJECTION.matrix * vec4(anchor, base_elev, 1.0);
    highp vec3 light_dir = props.light_dir.xyz;
#endif

    highp float meters_per_unit = scale_val;
    if (props.scale_mode != 0) {
        highp float persp = max(anchor_clip.w, 1e-4) / max(paintParams.camera_to_center_distance, 1e-4);
        highp float flat_m_per_px = tile_scale.w / tile_units_per_meter;
#ifdef PROJECTION_GLOBE
        highp float globe_m_per_px = MLN_ELEM(drawableVector).interp_b.z * GLTF_GLOBE_RADIUS;
        meters_per_unit = scale_val * mix(flat_m_per_px, globe_m_per_px, MLN_PROJECTION.projection_transition) * persp;
#else
        meters_per_unit = scale_val * flat_m_per_px * persp;
#endif
    }

    highp float h_rad = heading_deg * (GLTF_PI / 180.0);
    highp float p_rad = pitch_deg * (GLTF_PI / 180.0);
    highp float r_rad = roll_deg * (GLTF_PI / 180.0);

    highp vec3 enu_m = gltf_rotate_to_enu(a_pos, h_rad, p_rad, r_rad) * meters_per_unit;
    highp vec3 normal_enu = gltf_rotate_to_enu(a_normal, h_rad, p_rad, r_rad);

    highp vec2 tile_pos = anchor + vec2(enu_m.x * tile_units_per_meter, -enu_m.y * tile_units_per_meter);
    highp float elev_m = base_elev + enu_m.z;

#ifdef PROJECTION_GLOBE
    highp vec3 sphere_offset = anchor_offset + (east * enu_m.x + north * enu_m.y + up * elev_m) / GLTF_GLOBE_RADIUS;
    highp vec4 globe_pos = MLN_PROJECTION.matrix * vec4(sphere_offset, 1.0);
    if (MLN_PROJECTION.projection_transition > 0.999) {
        gl_Position = globe_pos;
    } else {
        highp vec4 flat_pos = MLN_PROJECTION.fallback_matrix * vec4(tile_pos, elev_m, 1.0);
        gl_Position = mix(flat_pos, globe_pos, MLN_PROJECTION.projection_transition);
    }
#else
    gl_Position = MLN_PROJECTION.matrix * vec4(tile_pos, elev_m, 1.0);
#endif

    v_normal_esu = vec3(normal_enu.x, -normal_enu.y, normal_enu.z);
    v_uv = a_texcoord;
    highp vec3 tint_srgb = tint_premul.a > 0.0 ? clamp(tint_premul.rgb / tint_premul.a, vec3(0.0), vec3(1.0)) : vec3(1.0);
    highp vec3 tint_lin = gltf_srgb_to_linear(tint_srgb);
    v_color_lin = vec4(a_vertex_color.rgb * tint_lin, a_vertex_color.a * tint_premul.a);
    v_light_dir = light_dir;
}
";

pub(crate) const FRAGMENT: &str = r"
highp float gltf_srgb_to_linear_ch(highp float c) {
    highp float x = clamp(c, 0.0, 1.0);
    return x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4);
}

highp vec3 gltf_srgb_to_linear(highp vec3 c) {
    return vec3(
        gltf_srgb_to_linear_ch(c.x),
        gltf_srgb_to_linear_ch(c.y),
        gltf_srgb_to_linear_ch(c.z)
    );
}

highp float gltf_linear_to_srgb_ch(highp float c) {
    highp float x = clamp(c, 0.0, 1.0);
    return x <= 0.0031308 ? x * 12.92 : 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

highp vec3 gltf_linear_to_srgb(highp vec3 c) {
    return vec3(
        gltf_linear_to_srgb_ch(c.x),
        gltf_linear_to_srgb_ch(c.y),
        gltf_linear_to_srgb_ch(c.z)
    );
}

MLN_LOC(0) in highp vec3 v_normal_esu;
MLN_LOC(1) in highp vec2 v_uv;
MLN_LOC(2) in highp vec4 v_color_lin;
MLN_LOC(3) in highp vec3 v_light_dir;

void main() {
    highp vec4 base_factor = MLN_ELEM(drawableVector).base_color_factor;
    highp vec4 emissive_cutoff = MLN_ELEM(drawableVector).emissive_and_cutoff;
    int alpha_mode = MLN_ELEM(drawableVector).alpha_mode;
    int unlit = MLN_ELEM(drawableVector).unlit;
    int has_texture = MLN_ELEM(drawableVector).has_texture;

    highp vec3 base_rgb = base_factor.rgb * v_color_lin.rgb;
    highp float base_alpha = base_factor.a * v_color_lin.a;

    highp vec4 texel = texture(u_base_color, v_uv);
    if (has_texture != 0) {
        highp vec3 tex_srgb = texel.a > 0.0 ? clamp(texel.rgb / texel.a, vec3(0.0), vec3(1.0)) : vec3(0.0);
        base_rgb *= gltf_srgb_to_linear(tex_srgb);
        base_alpha *= texel.a;
    }

    if (alpha_mode == 1 && base_alpha < emissive_cutoff.w) {
        discard;
    }

    highp float mat_alpha = alpha_mode == 2 ? base_alpha : 1.0;
    highp float final_alpha = clamp(mat_alpha * props.globe_light_dir.w, 0.0, 1.0);

    highp vec3 lit_lin = base_rgb;
    if (unlit == 0) {
        highp vec3 n = normalize(v_normal_esu);
        if (!gl_FrontFacing) {
            n = -n;
        }
        highp float intensity = props.light_dir.w;
        highp float ndotl = max(dot(n, normalize(v_light_dir)), 0.0);
        highp float hemi = mix(0.28, 0.42, clamp(n.z * 0.5 + 0.5, 0.0, 1.0));
        highp float ambient = hemi * (1.0 - 0.5 * intensity);
        highp float direct = ndotl * (0.35 + 0.95 * intensity);
        lit_lin = base_rgb * (vec3(ambient) + props.light_color.rgb * direct) + emissive_cutoff.xyz;
    }

    highp vec3 out_srgb = gltf_linear_to_srgb(lit_lin);
    fragColor = vec4(out_srgb * final_alpha, final_alpha);
}
";
