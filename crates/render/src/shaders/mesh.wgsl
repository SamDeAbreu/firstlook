// Cells of curvilinear and unstructured grids, forward-projected per
// vertex and colored per cell. Projection functions come from
// projection.wgsl.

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
    values_width: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var cmap_tex: texture_2d<f32>;
@group(0) @binding(2) var cmap_sampler: sampler;
@group(1) @binding(0) var values_tex: texture_2d<f32>;

struct VsIn {
    @location(0) lonlat: vec2<f32>,
    @location(1) center_lon: f32,
    @location(2) cell: u32,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) plane: vec2<f32>,
    @location(1) hidden: f32,
    @location(2) @interpolate(flat) cell: u32,
};

@vertex
fn vs_mesh(v: VsIn, @builtin(instance_index) inst: u32) -> VsOut {
    // Unwrap the whole cell around its centre so cells crossing the
    // antimeridian stay in one piece, then shift by a full turn for the
    // copies drawn left and right of world maps.
    let lc = radians(v.center_lon) - u.center.x;
    let shift = wrap_pi(lc) - lc + (f32(inst) - 1.0) * 2.0 * PI * select(0.0, 1.0, u.proj <= 4u);
    let l = radians(v.lonlat.x) - u.center.x + shift;
    let p = radians(clamp(v.lonlat.y, -90.0, 90.0));
    let q = forward_projection(l, p);
    var out: VsOut;
    let ndc = (q.xy - u.plane_min) / (u.plane_max - u.plane_min) * 2.0 - vec2<f32>(1.0);
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.plane = q.xy;
    out.hidden = 1.0 - q.z;
    out.cell = v.cell;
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
    let w = u.values_width;
    let v = textureLoad(values_tex, vec2<i32>(i32(in.cell % w), i32(in.cell / w)), 0).r;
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
