// Cells of curvilinear and unstructured grids, forward-projected per
// vertex and colored per cell. Vertices are pulled from textures (no
// vertex buffer): vertex 3t + k is corner k of fan triangle t. Projection
// functions come from projection.wgsl.

struct Uniforms {
    plane_min: vec2<f32>,
    plane_max: vec2<f32>,
    center: vec2<f32>,
    frange: vec2<f32>,
    cmap_row: f32,
    cmap_rows: f32,
    linthresh: f32,
    scale: u32,
    levels: u32,
    flags: u32,
    proj: u32,
    opacity: f32,
    tex_width: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var cmap_tex: texture_2d<f32>;
@group(0) @binding(2) var cmap_sampler: sampler;
@group(1) @binding(0) var values_tex: texture_2d_array<f32>;
// Corners (lon, lat in degrees), per cell (offset, offset less first
// triangle), and the cell of each triangle: square layers of tex_width.
@group(2) @binding(0) var corners_tex: texture_2d_array<f32>;
@group(2) @binding(1) var cells_tex: texture_2d_array<u32>;
@group(2) @binding(2) var tris_tex: texture_2d_array<u32>;

// Texel and layer of element i of an array texture.
fn texel(i: u32) -> vec3<i32> {
    let w = u.tex_width;
    let layer = i / (w * w);
    let r = i - layer * w * w;
    return vec3<i32>(i32(r % w), i32(r / w), i32(layer));
}

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) plane: vec2<f32>,
    @location(1) hidden: f32,
    @location(2) @interpolate(flat) cell: u32,
};

@vertex
fn vs_mesh(@builtin(vertex_index) vi: u32, @builtin(instance_index) inst: u32) -> VsOut {
    let t = vi / 3u;
    let k = vi % 3u;
    let tt = texel(t);
    let cell = textureLoad(tris_tex, tt.xy, tt.z, 0).r;
    let ct = texel(cell);
    let c = textureLoad(cells_tex, ct.xy, ct.z, 0).xy;
    // Fan triangle j = t - first of the cell: corners 0, j + 1, j + 2.
    let corner = select(c.y + t + k, c.x, k == 0u);
    let vt = texel(corner);
    let lonlat = textureLoad(corners_tex, vt.xy, vt.z, 0).xy;
    let ft = texel(c.x);
    let first = textureLoad(corners_tex, ft.xy, ft.z, 0).x;
    // The cell is unwrapped around its first corner: shift it whole so
    // that corner is within half a turn of the centre (cells crossing the
    // antimeridian stay in one piece), then by a full turn for the copies
    // drawn left and right of world maps.
    let lc = radians(first) - u.center.x;
    let shift = wrap_pi(lc) - lc + (f32(inst) - 1.0) * 2.0 * PI * select(0.0, 1.0, u.proj <= 4u);
    let l = radians(lonlat.x) - u.center.x + shift;
    let p = radians(clamp(lonlat.y, -90.0, 90.0));
    let q = forward_projection(l, p);
    var out: VsOut;
    let ndc = (q.xy - u.plane_min) / (u.plane_max - u.plane_min) * 2.0 - vec2<f32>(1.0);
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.plane = q.xy;
    out.hidden = 1.0 - q.z;
    out.cell = cell;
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

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_mesh(in: VsOut) -> @location(0) vec4<f32> {
    if (in.hidden > 1.0e-4) {
        discard;
    }
    // Clip to the map's outline (world maps draw shifted copies).
    if (u.proj <= 4u && inverse_projection(in.plane.x, in.plane.y).z < 0.5) {
        discard;
    }
    let vt = texel(in.cell);
    let v = textureLoad(values_tex, vt.xy, vt.z, 0).r;
    if (!is_finite(v)) {
        discard;
    }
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
    let tc = vec2<f32>(t * (255.0 / 256.0) + 0.5 / 256.0, (u.cmap_row + 0.5) / u.cmap_rows);
    var rgb = textureSampleLevel(cmap_tex, cmap_sampler, tc, 0.0).rgb;
    if ((u.flags & 2u) != 0u) {
        rgb = srgb_to_linear(rgb);
    }
    return vec4<f32>(rgb * u.opacity, u.opacity);
}
