//! CF/NUG value decoding: `_FillValue`, `missing_value`, `valid_*`,
//! `_Unsigned`, `scale_factor` and `add_offset`. Missing values become NaN.

use crate::model::{AttrValue, DType, Variable};
use serde::{Deserialize, Serialize};

/// netCDF's default fill for float/double (`NC_FILL_FLOAT`/`NC_FILL_DOUBLE`):
/// unwritten values read back as this when no `_FillValue` is set.
const NC_FILL_FLOAT: f64 = 9.969_209_968_386_869e36;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decoder {
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    /// Raw (packed) values that mean "missing".
    pub missing: Vec<f64>,
    /// Valid range bounds in raw (packed) units.
    pub valid_min: Option<f64>,
    pub valid_max: Option<f64>,
    /// Bits of a signed integer type flagged `_Unsigned = "true"`.
    pub unsigned_bits: Option<u32>,
    /// Mask values at or above `NC_FILL_FLOAT`-ish magnitude (float vars
    /// with no explicit fill).
    pub mask_default_fill: bool,
}

impl Decoder {
    pub fn for_variable(v: &Variable) -> Decoder {
        let mut d = Decoder::default();
        if !v.dtype.is_numeric() {
            return d;
        }
        let scale = v.attr("scale_factor").and_then(AttrValue::as_f64);
        let offset = v.attr("add_offset").and_then(AttrValue::as_f64);
        d.scale = scale.filter(|s| *s != 1.0 && s.is_finite());
        d.offset = offset.filter(|o| *o != 0.0 && o.is_finite());

        if v.dtype.is_integer()
            && !v.dtype.is_unsigned()
            && v.attr_str("_Unsigned")
                .is_some_and(|s| s.eq_ignore_ascii_case("true"))
        {
            d.unsigned_bits = Some(v.dtype.size() as u32 * 8);
        }

        let mut has_fill = false;
        if let Some(f) = v.attr("_FillValue") {
            has_fill = true;
            d.missing.extend(f.as_f64s().into_iter().take(1));
        }
        if let Some(m) = v.attr("missing_value") {
            d.missing.extend(m.as_f64s());
        }
        // Raw values compare after the _Unsigned reinterpretation.
        if let Some(bits) = d.unsigned_bits {
            for m in &mut d.missing {
                *m = to_unsigned(*m, bits);
            }
        }

        // valid_* are in packed units when they share the variable's type
        // class; a float valid_range on packed ints is in unpacked units.
        let packed = d.scale.is_some() || d.offset.is_some();
        let to_raw = |x: f64, attr: &AttrValue| -> f64 {
            let attr_is_float = matches!(attr, AttrValue::Floats(_));
            if packed && v.dtype.is_integer() && attr_is_float {
                (x - d.offset.unwrap_or(0.0)) / d.scale.unwrap_or(1.0)
            } else {
                x
            }
        };
        if let Some(r) = v.attr("valid_range") {
            let vals = r.as_f64s();
            if vals.len() == 2 {
                d.valid_min = Some(to_raw(vals[0], r));
                d.valid_max = Some(to_raw(vals[1], r));
            }
        }
        if let Some(a) = v.attr("valid_min") {
            d.valid_min = a.as_f64().map(|x| to_raw(x, a));
        }
        if let Some(a) = v.attr("valid_max") {
            d.valid_max = a.as_f64().map(|x| to_raw(x, a));
        }
        // A negative scale flips the raw ordering of an unpacked range.
        if let (Some(lo), Some(hi)) = (d.valid_min, d.valid_max)
            && lo > hi
        {
            d.valid_min = Some(hi);
            d.valid_max = Some(lo);
        }

        d.mask_default_fill = !has_fill && matches!(v.dtype, DType::F32 | DType::F64);
        d
    }

    /// True when decoding changes nothing.
    pub fn is_identity(&self) -> bool {
        self.scale.is_none()
            && self.offset.is_none()
            && self.missing.is_empty()
            && self.valid_min.is_none()
            && self.valid_max.is_none()
            && self.unsigned_bits.is_none()
            && !self.mask_default_fill
    }

    pub fn is_packed(&self) -> bool {
        self.scale.is_some() || self.offset.is_some()
    }

    fn raw_is_missing(&self, raw: f64) -> bool {
        if raw.is_nan() {
            return true;
        }
        if self
            .missing
            .iter()
            .any(|&m| m == raw || (m as f32 as f64) == raw)
        {
            return true;
        }
        if self.valid_min.is_some_and(|lo| raw < lo) || self.valid_max.is_some_and(|hi| raw > hi) {
            return true;
        }
        self.mask_default_fill && raw.abs() >= NC_FILL_FLOAT * 0.999_999
    }

    /// Decode one raw value; `None` when missing.
    pub fn decode(&self, raw: f64) -> Option<f64> {
        let raw = match self.unsigned_bits {
            Some(bits) => to_unsigned(raw, bits),
            None => raw,
        };
        if self.raw_is_missing(raw) {
            return None;
        }
        Some(raw * self.scale.unwrap_or(1.0) + self.offset.unwrap_or(0.0))
    }

    /// Decode in place; missing values become NaN.
    pub fn apply_f32(&self, data: &mut [f32]) {
        if self.is_identity() {
            return;
        }
        let scale = self.scale.unwrap_or(1.0);
        let offset = self.offset.unwrap_or(0.0);
        // Fast path: compare in f32, which is how the values arrived.
        let missing32: Vec<f32> = self.missing.iter().map(|&m| m as f32).collect();
        let lo = self.valid_min.map(|x| x as f32);
        let hi = self.valid_max.map(|x| x as f32);
        let big = (NC_FILL_FLOAT * 0.999_999) as f32;
        let unsigned = self.unsigned_bits.map(|b| 2f64.powi(b as i32) as f32);
        if unsigned.is_none() && scale == 1.0 && offset == 0.0 && missing32.len() <= 1 {
            // Masking only (the common case): one branch-free pass the
            // compiler vectorizes. NaN fails both range tests.
            let lo = lo.unwrap_or(f32::NEG_INFINITY);
            let hi = hi.unwrap_or(f32::INFINITY);
            let mask_big = self.mask_default_fill;
            let m = missing32.first().copied();
            let ok = |r: f32| r >= lo && r <= hi && !(mask_big && r.abs() >= big);
            match m {
                Some(m) => {
                    for x in data.iter_mut() {
                        let r = *x;
                        *x = if ok(r) && r != m { r } else { f32::NAN };
                    }
                }
                None => {
                    for x in data.iter_mut() {
                        let r = *x;
                        *x = if ok(r) { r } else { f32::NAN };
                    }
                }
            }
            return;
        }
        for x in data.iter_mut() {
            let mut r = *x;
            if let Some(wrap) = unsigned
                && r < 0.0
            {
                r += wrap;
            }
            let missing = r.is_nan()
                || missing32.contains(&r)
                || lo.is_some_and(|lo| r < lo)
                || hi.is_some_and(|hi| r > hi)
                || (self.mask_default_fill && r.abs() >= big);
            *x = if missing {
                f32::NAN
            } else if scale != 1.0 || offset != 0.0 {
                (r as f64 * scale + offset) as f32
            } else {
                r
            };
        }
    }

    /// Decode in place for f64 data (coordinates).
    pub fn apply_f64(&self, data: &mut [f64]) {
        if self.is_identity() {
            return;
        }
        for x in data.iter_mut() {
            *x = self.decode(*x).unwrap_or(f64::NAN);
        }
    }
}

fn to_unsigned(raw: f64, bits: u32) -> f64 {
    if raw < 0.0 {
        raw + 2f64.powi(bits as i32)
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Attribute, Dimension, Storage};

    #[test]
    fn masking_fast_path_matches_the_general_one() {
        let vals: Vec<f32> = vec![
            1.0,
            -3.0,
            f32::NAN,
            -999.0,
            1e30,
            -1e37,
            9.97e36,
            f32::INFINITY,
            f32::NEG_INFINITY,
            50.0,
            0.0,
            -0.0,
        ];
        for missing in [vec![], vec![-999.0]] {
            for (lo, hi) in [(None, None), (Some(-5.0), Some(40.0)), (Some(0.0), None)] {
                for mask_default_fill in [false, true] {
                    let d = Decoder {
                        scale: None,
                        offset: None,
                        missing: missing.clone(),
                        valid_min: lo,
                        valid_max: hi,
                        unsigned_bits: None,
                        mask_default_fill,
                    };
                    let mut fast = vals.clone();
                    d.apply_f32(&mut fast);
                    let big = (NC_FILL_FLOAT * 0.999_999) as f32;
                    for (x, &r) in fast.iter().zip(&vals) {
                        let gone = r.is_nan()
                            || missing.iter().any(|&m| m as f32 == r)
                            || lo.is_some_and(|lo| r < lo as f32)
                            || hi.is_some_and(|hi| r > hi as f32)
                            || (mask_default_fill && r.abs() >= big);
                        if gone {
                            assert!(x.is_nan(), "{r} kept as {x}");
                        } else {
                            assert_eq!(x.to_bits(), r.to_bits(), "{r} became {x}");
                        }
                    }
                }
            }
        }
    }

    fn var(dtype: DType, attrs: Vec<(&str, AttrValue)>) -> Variable {
        Variable {
            name: "v".into(),
            path: "/v".into(),
            dims: vec![Dimension {
                name: "x".into(),
                len: 4,
                unlimited: false,
            }],
            dtype,
            attrs: attrs
                .into_iter()
                .map(|(n, value)| Attribute {
                    name: n.into(),
                    value,
                })
                .collect(),
            storage: Storage::default(),
        }
    }

    #[test]
    fn scale_offset_and_fill() {
        let v = var(
            DType::I16,
            vec![
                ("scale_factor", AttrValue::Floats(vec![0.01])),
                ("add_offset", AttrValue::Floats(vec![273.15])),
                ("_FillValue", AttrValue::Ints(vec![-32767])),
            ],
        );
        let d = Decoder::for_variable(&v);
        let mut x = [0.0f32, 100.0, -32767.0, -100.0];
        d.apply_f32(&mut x);
        assert!((x[0] - 273.15).abs() < 1e-4);
        assert!((x[1] - 274.15).abs() < 1e-4);
        assert!(x[2].is_nan());
        assert!((x[3] - 272.15).abs() < 1e-4);
        assert_eq!(d.decode(-32767.0), None);
    }

    #[test]
    fn missing_value_list_and_valid_range() {
        let v = var(
            DType::F32,
            vec![
                ("missing_value", AttrValue::Floats(vec![-999.0, -888.0])),
                ("valid_range", AttrValue::Floats(vec![0.0, 100.0])),
            ],
        );
        let d = Decoder::for_variable(&v);
        let mut x = [-999.0f32, -888.0, 50.0, 101.0, -1.0];
        d.apply_f32(&mut x);
        assert!(x[0].is_nan() && x[1].is_nan() && x[3].is_nan() && x[4].is_nan());
        assert_eq!(x[2], 50.0);
    }

    #[test]
    fn float_valid_range_on_packed_int_is_unpacked() {
        let v = var(
            DType::I16,
            vec![
                ("scale_factor", AttrValue::Floats(vec![0.5])),
                ("valid_max", AttrValue::Floats(vec![10.0])),
            ],
        );
        let d = Decoder::for_variable(&v);
        assert_eq!(d.decode(20.0), Some(10.0));
        assert_eq!(d.decode(21.0), None);
    }

    #[test]
    fn unsigned_bytes() {
        let v = var(
            DType::I8,
            vec![
                ("_Unsigned", AttrValue::Str("true".into())),
                ("_FillValue", AttrValue::Ints(vec![-1])),
            ],
        );
        let d = Decoder::for_variable(&v);
        let mut x = [-1.0f32, -2.0, 5.0];
        d.apply_f32(&mut x);
        assert!(x[0].is_nan());
        assert_eq!(x[1], 254.0);
        assert_eq!(x[2], 5.0);
    }

    #[test]
    fn default_float_fill() {
        let v = var(DType::F32, vec![]);
        let d = Decoder::for_variable(&v);
        let mut x = [9.969_21e36f32, 1.0];
        d.apply_f32(&mut x);
        assert!(x[0].is_nan());
        assert_eq!(x[1], 1.0);
        // An explicit fill disables the default.
        let v = var(
            DType::F32,
            vec![("_FillValue", AttrValue::Floats(vec![-1.0]))],
        );
        assert!(!Decoder::for_variable(&v).mask_default_fill);
    }

    #[test]
    fn identity() {
        let v = var(DType::I32, vec![]);
        assert!(Decoder::for_variable(&v).is_identity());
    }
}
