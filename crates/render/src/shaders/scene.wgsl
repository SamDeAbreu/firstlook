// 3-D scenes drawn offscreen: height surfaces, ray-marched volumes, point
// clouds and the bounding box. World space: x east (data x), y up (value or
// vertical dimension), z toward the viewer at the default view (data y
// grows toward -z). The data box spans [-half, half].

struct Uniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    half: vec4<f32>,
    // Grid size of the surface/volume data (nx, ny, nz).
    grid: vec4<f32>,
    frange: vec2<f32>,
    cmap_row: f32,
    cmap_rows: f32,
    linthresh: f32,
    scale: u32,   // 0 linear, 1 log, 2 symlog
    levels: u32,
    // bit0 reversed, bit1 sRGB target (blit only), bit4 solid cut faces
    flags: u32,
    mode: u32,    // volume: 0 DVR, 1 MIP, 2 MinIP, 3 average
    steps: u32,
    density: f32,
    opacity: f32,
    point_px: f32,
    viewport_w: f32,
    viewport_h: f32,
    _pad: f32,
    line_color: vec4<f32>,
    // Crop box in world space.
    clip_lo: vec4<f32>,
    clip_hi: vec4<f32>,
    // Volume texel to value: v = texel * y + x (the texture holds the
    // data normalized to its own range, for half-float precision).
    vol_xform: vec4<f32>,
    // Opacity transfer function: 256 values, 4 per vec4.
    opacity_lut: array<vec4<f32>, 64>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var cmap_tex: texture_2d<f32>;
@group(0) @binding(2) var lin_sampler: sampler;

fn is_finite(v: f32) -> bool {
    return (bitcast<u32>(v) & 0x7f800000u) != 0x7f800000u;
}

fn fwd(v: f32) -> f32 {
    if (u.scale == 1u) {
        return log(max(v, 1.0e-37));
    }
    if (u.scale == 2u) {
        return sign(v) * log(1.0 + abs(v) / u.linthresh);
    }
    return v;
}

/// Whether a value is drawn (missing values are not).
fn shown(v: f32) -> bool {
    return is_finite(v);
}

/// Whether a world position is inside the crop box (with a little slack).
fn in_crop(p: vec3<f32>) -> bool {
    let e = 1.0e-4;
    return all(p >= u.clip_lo.xyz - vec3<f32>(e)) && all(p <= u.clip_hi.xyz + vec3<f32>(e));
}

fn normalize_value(v: f32) -> f32 {
    let span = u.frange.y - u.frange.x;
    var t = 0.5;
    if (span != 0.0) {
        t = clamp((fwd(v) - u.frange.x) / span, 0.0, 1.0);
    }
    if (u.levels > 1u) {
        let n = f32(u.levels);
        t = (min(floor(t * n), n - 1.0) + 0.5) / n;
    }
    if ((u.flags & 1u) != 0u) {
        t = 1.0 - t;
    }
    return t;
}

fn cmap(t: f32) -> vec3<f32> {
    let tc = vec2<f32>(t * (255.0 / 256.0) + 0.5 / 256.0, (u.cmap_row + 0.5) / u.cmap_rows);
    return textureSampleLevel(cmap_tex, lin_sampler, tc, 0.0).rgb;
}

fn opacity_at(t: f32) -> f32 {
    let x = clamp(t, 0.0, 1.0) * 255.0;
    let i = u32(floor(x));
    let j = min(i + 1u, 255u);
    let f = x - floor(x);
    let a = u.opacity_lut[i / 4u][i % 4u];
    let b = u.opacity_lut[j / 4u][j % 4u];
    return mix(a, b, f);
}

// ---- Surface ----

@group(1) @binding(0) var height_tex: texture_2d<f32>;

struct SurfOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) value: f32,
    @location(2) world: vec3<f32>,
};

fn height_at(i: i32, j: i32) -> f32 {
    let n = vec2<i32>(u.grid.xy);
    return textureLoad(height_tex, clamp(vec2<i32>(i, j), vec2<i32>(0), n - vec2<i32>(1)), 0).r;
}

fn surface_point(i: i32, j: i32, v: f32) -> vec3<f32> {
    let n = u.grid.xy - vec2<f32>(1.0);
    let x = (f32(i) / max(n.x, 1.0) - 0.5) * 2.0 * u.half.x;
    let z = (0.5 - f32(j) / max(n.y, 1.0)) * 2.0 * u.half.z;
    var t = 0.5;
    if (is_finite(v)) {
        let span = u.frange.y - u.frange.x;
        if (span != 0.0) {
            t = clamp((fwd(v) - u.frange.x) / span, 0.0, 1.0);
        }
    }
    let y = (t - 0.5) * 2.0 * u.half.y;
    return vec3<f32>(x, y, z);
}

@vertex
fn vs_surface(@builtin(vertex_index) vi: u32) -> SurfOut {
    let nx = u32(u.grid.x);
    let quad = vi / 6u;
    let corner = vi % 6u;
    let qi = i32(quad % (nx - 1u));
    let qj = i32(quad / (nx - 1u));
    // Two triangles: (0,0) (1,0) (0,1) and (1,0) (1,1) (0,1).
    var offs = array<vec2<i32>, 6>(
        vec2<i32>(0, 0), vec2<i32>(1, 0), vec2<i32>(0, 1),
        vec2<i32>(1, 0), vec2<i32>(1, 1), vec2<i32>(0, 1),
    );
    let o = offs[corner];
    let i = qi + o.x;
    let j = qj + o.y;
    let v = height_at(i, j);
    let p = surface_point(i, j, v);
    // Normal from neighbouring points (missing neighbours use this one).
    var l = height_at(i - 1, j);
    var r = height_at(i + 1, j);
    var d = height_at(i, j - 1);
    var t = height_at(i, j + 1);
    if (!is_finite(l)) { l = v; }
    if (!is_finite(r)) { r = v; }
    if (!is_finite(d)) { d = v; }
    if (!is_finite(t)) { t = v; }
    let dx = surface_point(i + 1, j, r) - surface_point(i - 1, j, l);
    let dz = surface_point(i, j + 1, t) - surface_point(i, j - 1, d);
    var out: SurfOut;
    out.pos = u.view_proj * vec4<f32>(p, 1.0);
    out.normal = normalize(cross(dz, dx));
    out.value = v;
    out.world = p;
    return out;
}

@fragment
fn fs_surface(in: SurfOut) -> @location(0) vec4<f32> {
    if (!shown(in.value)) {
        discard;
    }
    let w = in.world;
    if (w.x < u.clip_lo.x - 1.0e-4 || w.x > u.clip_hi.x + 1.0e-4 || w.z < u.clip_lo.z - 1.0e-4 || w.z > u.clip_hi.z + 1.0e-4) {
        discard;
    }
    let base = cmap(normalize_value(in.value));
    var n = normalize(in.normal);
    let view = normalize(u.eye.xyz - in.world);
    if (dot(n, view) < 0.0) {
        n = -n; // light the underside too
    }
    let light = normalize(vec3<f32>(0.4, 1.0, 0.3));
    let diffuse = max(dot(n, light), 0.0);
    let head = max(dot(n, view), 0.0);
    let shade = 0.35 + 0.45 * diffuse + 0.25 * head;
    return vec4<f32>(base * shade * u.opacity, u.opacity);
}

// ---- Volume ----

@group(1) @binding(0) var vol_tex: texture_3d<f32>;

struct FullOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FullOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: FullOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}

fn unproject(ndc: vec3<f32>) -> vec3<f32> {
    let p = u.inv_view_proj * vec4<f32>(ndc, 1.0);
    return p.xyz / p.w;
}

@fragment
fn fs_volume(in: FullOut) -> @location(0) vec4<f32> {
    let ndc = vec2<f32>(in.pos.x / u.viewport_w * 2.0 - 1.0, 1.0 - in.pos.y / u.viewport_h * 2.0);
    let a = unproject(vec3<f32>(ndc, 0.0));
    let b = unproject(vec3<f32>(ndc, 1.0));
    let dir = normalize(b - a);
    // Slab intersection with the crop box.
    let inv = 1.0 / dir;
    let t0 = (u.clip_lo.xyz - a) * inv;
    let t1 = (u.clip_hi.xyz - a) * inv;
    let tn = min(t0, t1);
    let tmin = max(max(tn.x, tn.y), tn.z);
    let tmax = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    // A crop of zero thickness (a single slice) is still hit.
    if (tmax < max(tmin, 0.0) - 1.0e-6) {
        discard;
    }
    let start = max(tmin, 0.0);
    let len = max(tmax - start, 0.0);
    // Solid cut faces: where the ray enters through a face the crop moved
    // inward, show the value there, opaque.
    if ((u.flags & 16u) != 0u && tmin > 0.0) {
        let e = 1.0e-4;
        var cut = false;
        if (tn.x >= tmin - 1.0e-6) {
            cut = (dir.x > 0.0 && u.clip_lo.x > -u.half.x + e) || (dir.x < 0.0 && u.clip_hi.x < u.half.x - e);
        } else if (tn.y >= tmin - 1.0e-6) {
            cut = (dir.y > 0.0 && u.clip_lo.y > -u.half.y + e) || (dir.y < 0.0 && u.clip_hi.y < u.half.y - e);
        } else {
            cut = (dir.z > 0.0 && u.clip_lo.z > -u.half.z + e) || (dir.z < 0.0 && u.clip_hi.z < u.half.z - e);
        }
        if (cut) {
            let p = a + dir * (tmin + 1.0e-5);
            let q = p / u.half.xyz * 0.5 + vec3<f32>(0.5);
            let v = textureSampleLevel(vol_tex, lin_sampler, vec3<f32>(q.x, 1.0 - q.z, q.y), 0.0).r * u.vol_xform.y + u.vol_xform.x;
            if (shown(v)) {
                return vec4<f32>(cmap(normalize_value(v)), 1.0) * u.opacity;
            }
        }
    }
    let n = max(u.steps, 8u);
    let dt = len / f32(n);
    // Opacity is defined per unit of the box's largest side, so the look
    // does not depend on the step count.
    let unit = dt / (2.0 * max(max(u.half.x, u.half.y), u.half.z));
    var col = vec3<f32>(0.0);
    var alpha = 0.0;
    var best = -1.0;
    var worst = 2.0;
    var sum = 0.0;
    var count = 0.0;
    for (var k = 0u; k < n; k++) {
        let p = a + dir * (start + (f32(k) + 0.5) * dt);
        let q = p / u.half.xyz * 0.5 + vec3<f32>(0.5);
        // Texture axes: x = data x, y = data y (world -z), z = vertical (world y).
        let uvw = vec3<f32>(q.x, 1.0 - q.z, q.y);
        let v = textureSampleLevel(vol_tex, lin_sampler, uvw, 0.0).r * u.vol_xform.y + u.vol_xform.x;
        if (!shown(v)) {
            continue;
        }
        let t = normalize_value(v);
        if (u.mode == 0u) {
            let s = 1.0 - pow(1.0 - clamp(opacity_at(t), 0.0, 0.999), u.density * unit * 100.0);
            col += (1.0 - alpha) * s * cmap(t);
            alpha += (1.0 - alpha) * s;
            if (alpha > 0.995) {
                break;
            }
        } else {
            best = max(best, t);
            worst = min(worst, t);
            sum += t;
            count += 1.0;
        }
    }
    if (u.mode == 0u) {
        return vec4<f32>(col, alpha) * u.opacity;
    }
    if (count == 0.0) {
        discard;
    }
    var t = sum / count;
    if (u.mode == 1u) {
        t = best;
    } else if (u.mode == 2u) {
        t = worst;
    }
    return vec4<f32>(cmap(t), 1.0) * u.opacity;
}

// ---- Points ----

struct PointIn {
    @location(0) p: vec4<f32>, // xyz world, w value
};

struct PointOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) value: f32,
    @location(2) world: vec3<f32>,
};

@vertex
fn vs_points(@builtin(vertex_index) vi: u32, pt: PointIn) -> PointOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi % 6u];
    var clip = u.view_proj * vec4<f32>(pt.p.xyz, 1.0);
    let px = vec2<f32>(u.point_px / u.viewport_w, u.point_px / u.viewport_h);
    clip = vec4<f32>(clip.xy + c * px * clip.w, clip.zw);
    var out: PointOut;
    out.pos = clip;
    out.uv = c;
    out.value = pt.p.w;
    out.world = pt.p.xyz;
    return out;
}

@fragment
fn fs_points(in: PointOut) -> @location(0) vec4<f32> {
    let r = dot(in.uv, in.uv);
    if (r > 1.0 || !shown(in.value) || !in_crop(in.world)) {
        discard;
    }
    // A little shading so dense clouds read as spheres.
    let shade = 1.0 - 0.35 * r;
    return vec4<f32>(cmap(normalize_value(in.value)) * shade * u.opacity, u.opacity);
}

// ---- Bounding box ----

struct LineOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_box(@builtin(vertex_index) vi: u32) -> LineOut {
    // 12 edges, 2 vertices each.
    var e = array<vec3<f32>, 24>(
        vec3<f32>(-1.0, -1.0, -1.0), vec3<f32>(1.0, -1.0, -1.0),
        vec3<f32>(-1.0, 1.0, -1.0), vec3<f32>(1.0, 1.0, -1.0),
        vec3<f32>(-1.0, -1.0, 1.0), vec3<f32>(1.0, -1.0, 1.0),
        vec3<f32>(-1.0, 1.0, 1.0), vec3<f32>(1.0, 1.0, 1.0),
        vec3<f32>(-1.0, -1.0, -1.0), vec3<f32>(-1.0, 1.0, -1.0),
        vec3<f32>(1.0, -1.0, -1.0), vec3<f32>(1.0, 1.0, -1.0),
        vec3<f32>(-1.0, -1.0, 1.0), vec3<f32>(-1.0, 1.0, 1.0),
        vec3<f32>(1.0, -1.0, 1.0), vec3<f32>(1.0, 1.0, 1.0),
        vec3<f32>(-1.0, -1.0, -1.0), vec3<f32>(-1.0, -1.0, 1.0),
        vec3<f32>(1.0, -1.0, -1.0), vec3<f32>(1.0, -1.0, 1.0),
        vec3<f32>(-1.0, 1.0, -1.0), vec3<f32>(-1.0, 1.0, 1.0),
        vec3<f32>(1.0, 1.0, -1.0), vec3<f32>(1.0, 1.0, 1.0),
    );
    var out: LineOut;
    let c = 0.5 * (u.clip_lo.xyz + u.clip_hi.xyz);
    let h = 0.5 * (u.clip_hi.xyz - u.clip_lo.xyz);
    out.pos = u.view_proj * vec4<f32>(c + e[vi] * h, 1.0);
    return out;
}

@fragment
fn fs_box() -> @location(0) vec4<f32> {
    return vec4<f32>(u.line_color.rgb * u.line_color.a, u.line_color.a);
}

