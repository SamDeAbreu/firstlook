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
    // bit0 reversed, bit1 sRGB target (blit only), bit4 solid cut faces,
    // bit5 the volume is a spherical shell (globe), bit6 the crop removes
    // what is inside it
    flags: u32,
    mode: u32,    // volume: 0 DVR, 1 MIP, 2 MinIP, 3 average
    steps: u32,
    density: f32,
    opacity: f32,
    point_px: f32,
    viewport_w: f32,
    viewport_h: f32,
    // Globe: radius of the top of the layers the crop keeps.
    top_r: f32,
    line_color: vec4<f32>,
    // Crop box in world space.
    clip_lo: vec4<f32>,
    clip_hi: vec4<f32>,
    // Volume texel to value: v = texel * y + x (the texture holds the
    // data normalized to its own range, for half-float precision).
    vol_xform: vec4<f32>,
    // Globe (flags bit5): longitude and latitude of the first texel and the
    // step per texel, in degrees (both ascending).
    geo: vec4<f32>,
    // Globe: inner and outer radius, 1 when longitude goes all the way
    // round, and 360 / step (texels per turn).
    shell: vec4<f32>,
    // Opacity transfer function: 256 values, 4 per vec4.
    opacity_lut: array<vec4<f32>, 64>,
    // Globe: level fraction (texture depth) at radius fraction k / 127.
    zmap: array<vec4<f32>, 32>,
    // Isosurface value (x), in data units.
    iso: vec4<f32>,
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
    let inside = all(p >= u.clip_lo.xyz - vec3<f32>(e)) && all(p <= u.clip_hi.xyz + vec3<f32>(e));
    return inside != ((u.flags & 64u) != 0u);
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
    let outside = w.x < u.clip_lo.x - 1.0e-4 || w.x > u.clip_hi.x + 1.0e-4 || w.z < u.clip_lo.z - 1.0e-4 || w.z > u.clip_hi.z + 1.0e-4;
    // With the crop cutting out, a surface keeps what is outside it.
    if (outside != ((u.flags & 64u) != 0u)) {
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

// ---- Globe: the volume as a spherical shell ----
//
// World: the north pole is +y, longitude 0 is +x and 90°E is −z (east
// runs anticlockwise seen from above the north pole). Levels are layers
// between the inner and outer radius, the first one innermost, spaced as
// `zmap` says (evenly by default). The crop box holds fractions (longitude, latitude, level).

fn globe_at(lon: f32, lat: f32, r: f32) -> vec3<f32> {
    let l = radians(lon);
    let p = radians(lat);
    return r * vec3<f32>(cos(p) * cos(l), sin(p), -cos(p) * sin(l));
}

/// Fractional texel indices (longitude, latitude) and the level fraction
/// of a world point.
fn globe_coords(p: vec3<f32>) -> vec3<f32> {
    let r = max(length(p), 1.0e-9);
    let lat = degrees(asin(clamp(p.y / r, -1.0, 1.0)));
    let lon = degrees(atan2(-p.z, p.x));
    let d = u.geo.y;
    // Turned into [first − half a step, first − half a step + 360).
    var x = lon - u.geo.x + 0.5 * d;
    x = x - 360.0 * floor(x / 360.0);
    let fi = x / d - 0.5;
    let fj = (lat - u.geo.z) / u.geo.w;
    let g = (r - u.shell.x) / max(u.shell.y - u.shell.x, 1.0e-9);
    return vec3<f32>(fi, fj, level_frac(g));
}

fn zmap_at(k: u32) -> f32 {
    return u.zmap[k / 4u][k % 4u];
}

/// Level fraction (texture depth) at radius fraction `g` of the shell.
fn level_frac(g: f32) -> f32 {
    if (g < 0.0 || g > 1.0) {
        return g;
    }
    let x = g * 127.0;
    let i = min(u32(floor(x)), 126u);
    let a = zmap_at(i);
    return a + (zmap_at(i + 1u) - a) * (x - f32(i));
}

fn globe_in_data(c: vec3<f32>) -> bool {
    let lon_ok = u.shell.z > 0.5 || c.x <= u.grid.x - 0.5;
    return lon_ok && c.y >= -0.5 && c.y <= u.grid.y - 0.5 && c.z >= 0.0 && c.z <= 1.0;
}

/// Fractions along the three axes, as the crop holds them.
fn globe_fracs(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(min((c.x + 0.5) / u.grid.x, 1.0), (c.y + 0.5) / u.grid.y, c.z);
}

fn globe_in_crop(c: vec3<f32>) -> bool {
    if (!globe_in_data(c)) {
        return false;
    }
    // Half a texel of slack, so a crop to one plane still shows it.
    let e = vec3<f32>(0.5) / max(u.grid.xyz, vec3<f32>(1.0));
    let f = globe_fracs(c);
    var inside = all(f.yz >= u.clip_lo.yz - e.yz) && all(f.yz <= u.clip_hi.yz + e.yz);
    if (u.clip_lo.x <= u.clip_hi.x) {
        inside = inside && f.x >= u.clip_lo.x - e.x && f.x <= u.clip_hi.x + e.x;
    } else {
        // Longitude across the seam (round the whole globe).
        inside = inside && (f.x >= u.clip_lo.x - e.x || f.x <= u.clip_hi.x + e.x);
    }
    return inside != ((u.flags & 64u) != 0u);
}

fn vol_sample(q: vec3<f32>) -> f32 {
    return textureSampleLevel(vol_tex, lin_sampler, q, 0.0).r * u.vol_xform.y + u.vol_xform.x;
}

fn globe_value(c: vec3<f32>) -> f32 {
    let nx = u.grid.x;
    let v = (c.y + 0.5) / u.grid.y;
    // Between the last longitude and the first one, round the back.
    if (c.x > nx - 1.0 && u.shell.z > 0.5) {
        let t = clamp((c.x - (nx - 1.0)) / max(u.shell.w - (nx - 1.0), 1.0e-6), 0.0, 1.0);
        let a = vol_sample(vec3<f32>((nx - 0.5) / nx, v, c.z));
        let b = vol_sample(vec3<f32>(0.5 / nx, v, c.z));
        return mix(a, b, t);
    }
    return vol_sample(vec3<f32>((c.x + 0.5) / nx, v, c.z));
}

/// Where a ray meets a sphere of radius `r` at the origin: (near, far),
/// or near > far when it misses.
fn sphere_hits(a: vec3<f32>, dir: vec3<f32>, r: f32) -> vec2<f32> {
    let b = dot(a, dir);
    let c = dot(a, a) - r * r;
    let disc = b * b - c;
    if (disc < 0.0) {
        return vec2<f32>(1.0, -1.0);
    }
    let s = sqrt(disc);
    return vec2<f32>(-b - s, -b + s);
}

fn globe_volume(a: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    let outer = sphere_hits(a, dir, u.shell.y);
    if (outer.x > outer.y || outer.y < 0.0) {
        discard;
    }
    var end = outer.y;
    // The Earth inside stops the ray (it is drawn before the volume).
    let core = sphere_hits(a, dir, u.shell.x);
    if (core.x <= core.y && core.x > 0.0) {
        end = min(end, core.x);
    }
    let start = max(outer.x, 0.0);
    return march(a, dir, start, end, 2.0 * u.shell.y);
}

// ---- Ray marching (box and globe) ----

/// The crop removes what is inside it instead of keeping it (flags bit6).
fn cut_out() -> bool {
    return (u.flags & 64u) != 0u;
}

/// Whether a world point is inside the data (the box, or the shell).
fn data_at(p: vec3<f32>) -> bool {
    if ((u.flags & 32u) != 0u) {
        return globe_in_data(globe_coords(p));
    }
    let e = 1.0e-4;
    return all(abs(p) <= u.half.xyz + vec3<f32>(e));
}

/// Whether a world point is in data the crop keeps.
fn kept_at(p: vec3<f32>) -> bool {
    if ((u.flags & 32u) != 0u) {
        return globe_in_crop(globe_coords(p));
    }
    return data_at(p) && in_crop(p);
}

/// The data value at a world point.
fn value_at(p: vec3<f32>) -> f32 {
    if ((u.flags & 32u) != 0u) {
        return globe_value(globe_coords(p));
    }
    let q = p / u.half.xyz * 0.5 + vec3<f32>(0.5);
    // Texture axes: x = data x, y = data y (world -z), z = vertical (world y).
    return vol_sample(vec3<f32>(q.x, 1.0 - q.z, q.y));
}

/// Gradient of the data at `p` (central differences `h` apart), in world
/// space; zero where a neighbour is missing.
fn grad_at(p: vec3<f32>, h: f32) -> vec3<f32> {
    let dx = vec3<f32>(h, 0.0, 0.0);
    let dy = vec3<f32>(0.0, h, 0.0);
    let dz = vec3<f32>(0.0, 0.0, h);
    let g = vec3<f32>(
        value_at(p + dx) - value_at(p - dx),
        value_at(p + dy) - value_at(p - dy),
        value_at(p + dz) - value_at(p - dz),
    );
    if (!all(g == g) || any(abs(g) > vec3<f32>(3.0e38))) {
        return vec3<f32>(0.0);
    }
    return g;
}

/// A lit isosurface at `p`, seen along `dir`.
fn iso_shade(p: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    // About half a texel: the data are linear in between.
    var h: f32;
    if ((u.flags & 32u) != 0u) {
        h = 0.5 * (u.shell.y - u.shell.x) / max(u.grid.z, 1.0);
    } else {
        let cell = 2.0 * u.half.xyz / max(u.grid.xzy, vec3<f32>(1.0));
        h = 0.5 * min(min(cell.x, cell.y), cell.z);
    }
    let g = grad_at(p, h);
    let view = -dir;
    var n = view;
    if (dot(g, g) > 0.0) {
        n = -normalize(g);
    }
    if (dot(n, view) < 0.0) {
        n = -n;
    }
    // A head light, raised a little and off to the left, plus ambient.
    let light = normalize(view + vec3<f32>(-0.3, 0.5, 0.0));
    let diffuse = max(dot(n, light), 0.0);
    let half_v = normalize(light + view);
    let spec = pow(max(dot(n, half_v), 0.0), 40.0);
    let base = cmap(normalize_value(u.iso.x));
    let c = base * (0.3 + 0.7 * diffuse) + vec3<f32>(0.25 * spec);
    return vec4<f32>(min(c, vec3<f32>(1.0)), 1.0) * u.opacity;
}

/// March the ray from `start` to `end`, compositing what the crop keeps.
/// `size` is the length opacity is defined over (so the look does not
/// depend on the step count).
fn march(a: vec3<f32>, dir: vec3<f32>, start: f32, end: f32, size: f32) -> vec4<f32> {
    let len = max(end - start, 0.0);
    let n = max(u.steps, 8u);
    let dt = len / f32(n);
    let unit = dt / size;
    let solid = (u.flags & 16u) != 0u;
    var col = vec3<f32>(0.0);
    var alpha = 0.0;
    var best = -1.0;
    var worst = 2.0;
    var sum = 0.0;
    var count = 0.0;
    var prev_p = a + dir * start;
    var prev_data = false;
    var prev_kept = false;
    let iso_mode = u.mode == 4u;
    let iso = u.iso.x;
    var prev_v = 0.0;
    var prev_ok = false;
    for (var k = 0u; k < n; k++) {
        let p = a + dir * (start + (f32(k) + 0.5) * dt);
        let in_data = data_at(p);
        let kept = in_data && kept_at(p);
        // Solid cut faces: the ray passes from data the crop removed into
        // data it keeps (or through a crop one plane thin).
        if (solid && prev_data && !prev_kept && in_data) {
            var lo = prev_p;
            var hi = p;
            var hit = kept;
            if (!hit) {
                // A thin crop between two samples: look between them.
                for (var j = 1u; j < 8u; j++) {
                    let q = mix(prev_p, p, f32(j) / 8.0);
                    if (kept_at(q)) {
                        hi = q;
                        hit = true;
                        break;
                    }
                    lo = q;
                }
            }
            if (hit) {
                for (var j = 0u; j < 8u; j++) {
                    let m = 0.5 * (lo + hi);
                    if (kept_at(m)) {
                        hi = m;
                    } else {
                        lo = m;
                    }
                }
                let v = value_at(hi);
                // An isosurface's cut is capped where inside it (above
                // the value).
                if (shown(v) && (!iso_mode || v >= iso)) {
                    let face = vec4<f32>(cmap(normalize_value(v)), 1.0) * u.opacity;
                    if (u.mode == 0u) {
                        return vec4<f32>(col, alpha) * u.opacity + face * (1.0 - alpha);
                    }
                    return face;
                }
            }
        }
        let last_p = prev_p;
        prev_p = p;
        prev_data = in_data;
        prev_kept = kept;
        if (!kept) {
            prev_ok = false;
            continue;
        }
        let v = value_at(p);
        if (!shown(v)) {
            prev_ok = false;
            continue;
        }
        if (iso_mode) {
            if (prev_ok && prev_v != v && (prev_v - iso) * (v - iso) <= 0.0) {
                // Home in on the crossing between the two samples.
                var lo = last_p;
                var hi = p;
                let below = prev_v < iso;
                for (var j = 0u; j < 8u; j++) {
                    let m = 0.5 * (lo + hi);
                    if ((value_at(m) < iso) == below) {
                        lo = m;
                    } else {
                        hi = m;
                    }
                }
                return iso_shade(0.5 * (lo + hi), dir);
            }
            prev_v = v;
            prev_ok = true;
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
    if (count == 0.0 || iso_mode) {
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

/// The Earth under a globe volume: a shaded sphere at the inner radius.
@fragment
fn fs_core(in: FullOut) -> @location(0) vec4<f32> {
    let ndc = vec2<f32>(in.pos.x / u.viewport_w * 2.0 - 1.0, 1.0 - in.pos.y / u.viewport_h * 2.0);
    let a = unproject(vec3<f32>(ndc, 0.0));
    let dir = normalize(unproject(vec3<f32>(ndc, 1.0)) - a);
    let h = sphere_hits(a, dir, u.shell.x);
    if (h.x > h.y || h.x < 0.0) {
        discard;
    }
    let p = a + dir * h.x;
    let n = normalize(p);
    let light = normalize(vec3<f32>(0.4, 1.0, 0.3));
    let shade = 0.3 + 0.35 * max(dot(n, light), 0.0) + 0.35 * max(dot(n, -dir), 0.0);
    return vec4<f32>(vec3<f32>(0.42, 0.44, 0.47) * shade, 1.0);
}

// Coastlines on the Earth's surface (pairs of longitude, latitude).
struct CoastOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vs_coast(@location(0) ll: vec2<f32>) -> CoastOut {
    let w = globe_at(ll.x, ll.y, u.shell.x * 1.002);
    var out: CoastOut;
    out.pos = u.view_proj * vec4<f32>(w, 1.0);
    out.world = w;
    return out;
}

@fragment
fn fs_coast(in: CoastOut) -> @location(0) vec4<f32> {
    // Only the side facing the camera.
    if (dot(in.world, u.eye.xyz - in.world) < 0.0) {
        discard;
    }
    return vec4<f32>(u.line_color.rgb * u.line_color.a, u.line_color.a);
}

/// The top of the kept layers: the outer surface, or lower when the crop
/// peels layers off.
fn shell_top() -> f32 {
    return u.top_r;
}

/// Faint coastlines on the top of the shell, drawn over the volume.
@vertex
fn vs_coast_top(@location(0) ll: vec2<f32>) -> CoastOut {
    let w = globe_at(ll.x, ll.y, shell_top() * 1.003);
    var out: CoastOut;
    out.pos = u.view_proj * vec4<f32>(w, 1.0);
    out.world = w;
    return out;
}

@fragment
fn fs_coast_top(in: CoastOut) -> @location(0) vec4<f32> {
    if (dot(in.world, u.eye.xyz - in.world) < 0.0) {
        discard;
    }
    // Only over data the crop keeps (not across a cut-away wedge or cap).
    let below = normalize(in.world) * (shell_top() - 1.0e-4 * u.shell.y);
    if (!globe_in_crop(globe_coords(below))) {
        discard;
    }
    let a = u.line_color.a * 0.4;
    return vec4<f32>(u.line_color.rgb * a, a);
}

@fragment
fn fs_volume(in: FullOut) -> @location(0) vec4<f32> {
    let ndc = vec2<f32>(in.pos.x / u.viewport_w * 2.0 - 1.0, 1.0 - in.pos.y / u.viewport_h * 2.0);
    let a = unproject(vec3<f32>(ndc, 0.0));
    let b = unproject(vec3<f32>(ndc, 1.0));
    let dir = normalize(b - a);
    if ((u.flags & 32u) != 0u) {
        return globe_volume(a, dir);
    }
    let size = 2.0 * max(max(u.half.x, u.half.y), u.half.z);
    let inv = 1.0 / dir;
    if (cut_out()) {
        // The crop removes a box from inside: march the whole data box.
        let d0 = (-u.half.xyz - a) * inv;
        let d1 = (u.half.xyz - a) * inv;
        let dn = min(d0, d1);
        let dmin = max(max(dn.x, dn.y), dn.z);
        let dmax = min(min(max(d0.x, d1.x), max(d0.y, d1.y)), max(d0.z, d1.z));
        if (dmax < max(dmin, 0.0)) {
            discard;
        }
        return march(a, dir, max(dmin, 0.0), dmax, size);
    }
    // Slab intersection with the crop box.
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
            let v = value_at(a + dir * (tmin + 1.0e-5));
            // An isosurface's cut is capped where inside it.
            if (shown(v) && (u.mode != 4u || v >= u.iso.x)) {
                return vec4<f32>(cmap(normalize_value(v)), 1.0) * u.opacity;
            }
        }
    }
    return march(a, dir, start, tmax, size);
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

