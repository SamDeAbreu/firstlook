// Heatmap: a 2-D float texture colored through a colormap atlas row.
// Normalization matches `norm.rs`.

struct Uniforms {
    // Visible data window in index space, mapped to the callback rect
    // (x left->right, y top->bottom). min may exceed max to flip an axis.
    view_min: vec2<f32>,
    view_max: vec2<f32>,
    data_size: vec2<f32>,
    // vmin, vmax already passed through the forward transform.
    frange: vec2<f32>,
    nan_color: vec4<f32>,
    cmap_row: f32,
    cmap_rows: f32,
    opacity: f32,
    linthresh: f32,
    scale: u32,     // 0 linear, 1 log, 2 symlog
    levels: u32,    // 0 continuous
    flags: u32,     // bit0 reversed, bit1 sRGB target, bit2 smooth
    _pad: u32,
    // Where the plane ends, in tile cells (partial coarse cells at the edge).
    clip_max: vec2<f32>,
    _pad2: vec2<f32>,
    // Projected paints (proj > 0): the map-plane window shown, x left->right
    // and y bottom->top; the projection centre (radians); the tile's first
    // source cell and cells per tile cell; the coordinate lookup's ranges
    // (start, span) in degrees.
    plane_min: vec2<f32>,
    plane_max: vec2<f32>,
    center: vec2<f32>,
    tile_origin: vec2<f32>,
    lut_lon: vec2<f32>,
    lut_lat: vec2<f32>,
    proj: u32,
    tile_factor: f32,
    _pad3: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var cmap_tex: texture_2d<f32>;
@group(0) @binding(2) var cmap_sampler: sampler;
@group(1) @binding(0) var data_tex: texture_2d<f32>;
@group(2) @binding(0) var lut_tex: texture_2d<f32>;

const PI: f32 = 3.14159265358979;
const HALF_PI: f32 = 1.57079632679490;
const QUARTER_PI: f32 = 0.78539816339745;
const SQRT2: f32 = 1.41421356237310;
const SQRT3_2: f32 = 0.86602540378444;
const MERCATOR_YMAX: f32 = 3.13130133052; // ln tan(45° + 85°/2)
const EE_A1: f32 = 1.340264;
const EE_A2: f32 = -0.081106;
const EE_A3: f32 = 0.000893;
const EE_A4: f32 = 0.003796;

fn wrap_pi(x: f32) -> f32 {
    return x - 2.0 * PI * floor((x + PI) / (2.0 * PI));
}

// Inverse of the azimuthal projections centred on (lon0, lat0): c is the
// angular distance from the centre.
fn azimuthal_inverse(x: f32, y: f32, r: f32, c: f32) -> vec2<f32> {
    let p0 = u.center.y;
    if (r < 1.0e-7) {
        return vec2<f32>(0.0, p0);
    }
    let p = asin(clamp(cos(c) * sin(p0) + y * sin(c) * cos(p0) / r, -1.0, 1.0));
    let l = atan2(x * sin(c), r * cos(c) * cos(p0) - y * sin(c) * sin(p0));
    return vec2<f32>(l, p);
}

// Plane point -> (lon, lat) in radians relative to the centre longitude;
// z = 0 outside the map. Mirrors `projection.rs`.
fn inverse_projection(x: f32, y: f32) -> vec3<f32> {
    switch u.proj {
        case 1u: { // Plate Carrée
            return vec3<f32>(x, y, select(0.0, 1.0, abs(x) <= PI && abs(y) <= HALF_PI));
        }
        case 2u: { // Mercator
            let ok = abs(x) <= PI && abs(y) <= MERCATOR_YMAX;
            return vec3<f32>(x, 2.0 * atan(exp(y)) - HALF_PI, select(0.0, 1.0, ok));
        }
        case 3u: { // Equal Earth: Newton on theta
            var t = y / EE_A1;
            for (var i = 0; i < 8; i++) {
                let t2 = t * t;
                let t6 = t2 * t2 * t2;
                let f = t * (EE_A1 + EE_A2 * t2 + t6 * (EE_A3 + EE_A4 * t2)) - y;
                let df = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
                t = t - f / df;
            }
            let s = sin(t) / SQRT3_2;
            let t2 = t * t;
            let t6 = t2 * t2 * t2;
            let d = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
            let l = 3.0 * x * d / (2.0 * sqrt(3.0) * cos(t));
            let ok = abs(s) <= 1.0 && abs(l) <= PI;
            return vec3<f32>(l, asin(clamp(s, -1.0, 1.0)), select(0.0, 1.0, ok));
        }
        case 4u: { // Mollweide
            let s = y / SQRT2;
            let t = asin(clamp(s, -1.0, 1.0));
            let l = PI * x / (2.0 * SQRT2 * cos(t));
            let p = asin(clamp((2.0 * t + sin(2.0 * t)) / PI, -1.0, 1.0));
            return vec3<f32>(l, p, select(0.0, 1.0, abs(s) <= 1.0 && abs(l) <= PI));
        }
        case 5u: { // Lambert azimuthal equal-area
            let r = length(vec2<f32>(x, y));
            let c = 2.0 * asin(clamp(r / 2.0, 0.0, 1.0));
            let lp = azimuthal_inverse(x, y, r, c);
            return vec3<f32>(lp, select(0.0, 1.0, r <= 2.0));
        }
        case 6u: { // North polar stereographic
            let r = length(vec2<f32>(x, y));
            return vec3<f32>(atan2(x, -y), HALF_PI - 2.0 * atan(r / 2.0), select(0.0, 1.0, r <= 2.0));
        }
        case 7u: { // South polar stereographic
            let r = length(vec2<f32>(x, y));
            return vec3<f32>(atan2(x, y), -(HALF_PI - 2.0 * atan(r / 2.0)), select(0.0, 1.0, r <= 2.0));
        }
        case 8u: { // Orthographic (globe)
            let r = length(vec2<f32>(x, y));
            let c = asin(clamp(r, 0.0, 1.0));
            let lp = azimuthal_inverse(x, y, r, c);
            return vec3<f32>(lp, select(0.0, 1.0, r <= 1.0));
        }
        default: {
            return vec3<f32>(0.0, 0.0, 0.0);
        }
    }
}

// Linear lookup in a row of the coordinate table; -1 outside it.
fn lut_lookup(row: i32, t: f32) -> f32 {
    if (t < 0.0 || t > 1.0) {
        return -1.0;
    }
    let n = textureDimensions(lut_tex).x;
    let x = t * f32(n - 1u);
    let i = min(i32(floor(x)), i32(n) - 2);
    let f = x - f32(i);
    let a = textureLoad(lut_tex, vec2<i32>(i, row), 0).r;
    let b = textureLoad(lut_tex, vec2<i32>(i + 1, row), 0).r;
    return mix(a, b, f);
}

// Source cell (fractional) under a map pixel; x < 0 when there is none.
fn projected_index(uv: vec2<f32>) -> vec2<f32> {
    let px = mix(u.plane_min.x, u.plane_max.x, uv.x);
    let py = mix(u.plane_max.y, u.plane_min.y, uv.y);
    let ll = inverse_projection(px, py);
    if (ll.z < 0.5) {
        return vec2<f32>(-1.0, -1.0);
    }
    let lon = degrees(wrap_pi(ll.x + u.center.x));
    let lat = degrees(ll.y);
    let l = u.lut_lon.x + (lon - u.lut_lon.x) - 360.0 * floor((lon - u.lut_lon.x) / 360.0);
    let ix = lut_lookup(0, (l - u.lut_lon.x) / u.lut_lon.y);
    let iy = lut_lookup(1, (lat - u.lut_lat.x) / u.lut_lat.y);
    if (ix < 0.0 || iy < 0.0) {
        return vec2<f32>(-1.0, -1.0);
    }
    return vec2<f32>(ix, iy);
}

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the viewport.
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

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

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn fetch(p: vec2<i32>) -> f32 {
    let size = vec2<i32>(u.data_size);
    let q = clamp(p, vec2<i32>(0), size - vec2<i32>(1));
    return textureLoad(data_tex, q, 0).r;
}

// Bilinear interpolation that never mixes in missing neighbours.
fn sample_smooth(idx: vec2<f32>) -> f32 {
    let p = idx - 0.5;
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let v00 = fetch(base);
    let v10 = fetch(base + vec2<i32>(1, 0));
    let v01 = fetch(base + vec2<i32>(0, 1));
    let v11 = fetch(base + vec2<i32>(1, 1));
    let w = vec4<f32>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
    var sum = 0.0;
    var wsum = 0.0;
    if (is_finite(v00)) { sum += v00 * w.x; wsum += w.x; }
    if (is_finite(v10)) { sum += v10 * w.y; wsum += w.y; }
    if (is_finite(v01)) { sum += v01 * w.z; wsum += w.z; }
    if (is_finite(v11)) { sum += v11 * w.w; wsum += w.w; }
    // Keep the nearest cell's missing-ness so coastlines stay crisp.
    let nearest = fetch(vec2<i32>(floor(idx)));
    if (!is_finite(nearest) || wsum <= 0.0) {
        return nearest;
    }
    return sum / wsum;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var idx = mix(u.view_min, u.view_max, in.uv);
    if (u.proj > 0u) {
        let src = projected_index(in.uv);
        if (src.x < 0.0) {
            discard;
        }
        idx = (src - u.tile_origin) / u.tile_factor;
    }
    if (idx.x < 0.0 || idx.y < 0.0 || idx.x >= u.data_size.x || idx.y >= u.data_size.y
        || idx.x >= u.clip_max.x || idx.y >= u.clip_max.y) {
        discard;
    }
    var v: f32;
    if ((u.flags & 4u) != 0u) {
        v = sample_smooth(idx);
    } else {
        v = textureLoad(data_tex, vec2<i32>(floor(idx)), 0).r;
    }
    var rgb: vec3<f32>;
    var a = u.opacity;
    if (!is_finite(v)) {
        rgb = u.nan_color.rgb;
        a = a * u.nan_color.a;
    } else {
        let t = normalize_value(v);
        let tc = vec2<f32>(t * (255.0 / 256.0) + 0.5 / 256.0, (u.cmap_row + 0.5) / u.cmap_rows);
        rgb = textureSampleLevel(cmap_tex, cmap_sampler, tc, 0.0).rgb;
    }
    if ((u.flags & 2u) != 0u) {
        rgb = srgb_to_linear(rgb);
    }
    // egui blends premultiplied alpha.
    return vec4<f32>(rgb * a, a);
}
