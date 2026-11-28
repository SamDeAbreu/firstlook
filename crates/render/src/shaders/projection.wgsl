// Map projections shared by the heatmap and mesh shaders. Expects a
// uniform `u` with `proj: u32` (see projection.rs ids) and `center:
// vec2<f32>` (lon0, lat0 in radians). Mirrors `projection.rs`.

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


// (lon, lat) in radians, lon relative to the centre longitude -> plane
// point; z = 0 where the point is not shown.
fn forward_projection(l: f32, p: f32) -> vec3<f32> {
    let p0 = u.center.y;
    switch u.proj {
        case 1u: {
            return vec3<f32>(l, p, 1.0);
        }
        case 2u: {
            let ok = abs(p) <= radians(85.0);
            let pc = clamp(p, -radians(85.0), radians(85.0));
            return vec3<f32>(l, log(tan(QUARTER_PI + pc / 2.0)), select(0.0, 1.0, ok));
        }
        case 3u: {
            let t = asin(SQRT3_2 * sin(p));
            let t2 = t * t;
            let t6 = t2 * t2 * t2;
            let d = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
            return vec3<f32>(2.0 * sqrt(3.0) * l * cos(t) / (3.0 * d), t * (EE_A1 + EE_A2 * t2 + t6 * (EE_A3 + EE_A4 * t2)), 1.0);
        }
        case 4u: {
            var t = p;
            let target_v = PI * sin(p);
            for (var i = 0; i < 12; i++) {
                let f = 2.0 * t + sin(2.0 * t) - target_v;
                let df = 2.0 + 2.0 * cos(2.0 * t);
                if (abs(df) < 1.0e-6) {
                    break;
                }
                t = t - f / df;
            }
            return vec3<f32>(2.0 * SQRT2 / PI * l * cos(t), SQRT2 * sin(t), 1.0);
        }
        case 5u: {
            let cosc = sin(p0) * sin(p) + cos(p0) * cos(p) * cos(l);
            let k = sqrt(2.0 / max(1.0 + cosc, 1.0e-6));
            return vec3<f32>(k * cos(p) * sin(l), k * (cos(p0) * sin(p) - sin(p0) * cos(p) * cos(l)), select(0.0, 1.0, cosc > -0.999));
        }
        case 6u: {
            let r = 2.0 * tan(QUARTER_PI - p / 2.0);
            return vec3<f32>(r * sin(l), -r * cos(l), select(0.0, 1.0, p >= 0.0));
        }
        case 7u: {
            let r = 2.0 * tan(QUARTER_PI + p / 2.0);
            return vec3<f32>(r * sin(l), r * cos(l), select(0.0, 1.0, p <= 0.0));
        }
        case 8u: {
            let cosc = sin(p0) * sin(p) + cos(p0) * cos(p) * cos(l);
            return vec3<f32>(cos(p) * sin(l), cos(p0) * sin(p) - sin(p0) * cos(p) * cos(l), select(0.0, 1.0, cosc >= 0.0));
        }
        default: {
            return vec3<f32>(0.0, 0.0, 0.0);
        }
    }
}
