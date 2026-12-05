//! Just enough unit algebra for derived variables: products of symbols with
//! integer powers, in the UDUNITS spellings netCDF files use (`m s-1`,
//! `kg m-2 s-1`, `m/s`, `m^2`, `m**-2`, `W.m-2`). Anything else is kept as
//! an opaque string.

/// Units as `symbol^power` terms in first-seen order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Units {
    terms: Vec<(String, i32)>,
}

impl Units {
    pub fn one() -> Units {
        Units::default()
    }

    pub fn symbol(s: &str, power: i32) -> Units {
        let mut u = Units::default();
        u.mul_term(s, power);
        u
    }

    /// Parse UDUNITS-style products; `None` for anything more elaborate
    /// (offsets, scale factors, `since`).
    pub fn parse(s: &str) -> Option<Units> {
        let s = s.trim();
        if s.is_empty() || s == "1" {
            return Some(Units::one());
        }
        if s.contains(" since ") || s.chars().any(|c| matches!(c, '(' | ')' | '@')) {
            return None;
        }
        let mut u = Units::default();
        // "a/b c" means a · b⁻¹ · c⁻¹ in UDUNITS? Only the token right after
        // '/' is inverted, which is what files mean by "m/s" and "W/m2".
        let mut invert_next = false;
        let mut token = String::new();
        let flush = |token: &mut String, invert: &mut bool, u: &mut Units| -> Option<()> {
            if token.is_empty() {
                return Some(());
            }
            let (sym, pow) = split_power(token)?;
            if sym != "1" {
                u.mul_term(&sym, if *invert { -pow } else { pow });
            }
            *invert = false;
            token.clear();
            Some(())
        };
        for c in s.replace("**", "^").chars() {
            match c {
                ' ' | '.' | '*' => flush(&mut token, &mut invert_next, &mut u)?,
                '/' => {
                    flush(&mut token, &mut invert_next, &mut u)?;
                    invert_next = true;
                }
                _ => token.push(c),
            }
        }
        flush(&mut token, &mut invert_next, &mut u)?;
        Some(u)
    }

    fn mul_term(&mut self, sym: &str, power: i32) {
        if power == 0 {
            return;
        }
        if let Some(t) = self.terms.iter_mut().find(|t| t.0 == sym) {
            t.1 += power;
        } else {
            self.terms.push((sym.to_string(), power));
        }
        self.terms.retain(|t| t.1 != 0);
    }

    pub fn combine(mut self, other: &Units) -> Units {
        for (s, p) in &other.terms {
            self.mul_term(s, *p);
        }
        self
    }

    pub fn pow(mut self, n: i32) -> Units {
        for t in &mut self.terms {
            t.1 *= n;
        }
        self.terms.retain(|t| t.1 != 0);
        self
    }

    pub fn inverse(self) -> Units {
        self.pow(-1)
    }

    /// The `n`th root, when every power divides by `n`.
    pub fn root(&self, n: i32) -> Option<Units> {
        if n == 0 || self.terms.iter().any(|t| t.1 % n != 0) {
            return None;
        }
        Some(Units {
            terms: self.terms.iter().map(|(s, p)| (s.clone(), p / n)).collect(),
        })
    }

    /// Angle in degrees (`degrees_north`, `degree_east`, `deg`, `°`).
    pub fn is_degrees(&self) -> bool {
        matches!(self.terms.as_slice(), [(s, 1)] if {
            let s = s.to_ascii_lowercase();
            (s.starts_with("degree") && !s.contains('c') && !s.contains('k') && !s.contains('f'))
                || s == "deg"
                || s == "°"
        })
    }

    pub fn is_one(&self) -> bool {
        self.terms.is_empty()
    }
}

impl std::fmt::Display for Units {
    /// Positive powers first, then negative, as in `kg m-2 s-1`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.terms.is_empty() {
            return write!(f, "1");
        }
        let mut parts = Vec::new();
        for (s, p) in self
            .terms
            .iter()
            .filter(|t| t.1 > 0)
            .chain(self.terms.iter().filter(|t| t.1 < 0))
        {
            parts.push(if *p == 1 {
                s.clone()
            } else {
                format!("{s}{p}")
            });
        }
        write!(f, "{}", parts.join(" "))
    }
}

/// `m-2` → ("m", -2); `m^2`, `m**2`, `m2` → ("m", 2); `K` → ("K", 1).
fn split_power(token: &str) -> Option<(String, i32)> {
    let t = token.to_string();
    let (sym, pow) = match t.find('^') {
        Some(i) => (t[..i].to_string(), t[i + 1..].parse::<i32>().ok()?),
        None => {
            let digits = t
                .char_indices()
                .find(|(_, c)| c.is_ascii_digit() || *c == '-' || *c == '+')
                .map(|(i, _)| i);
            match digits {
                Some(0) => {
                    // A bare number: only "1" is meaningful.
                    return (t == "1").then(|| ("1".to_string(), 1));
                }
                Some(i) => (t[..i].to_string(), t[i..].parse::<i32>().ok()?),
                None => (t.clone(), 1),
            }
        }
    };
    if sym.is_empty()
        || !sym
            .chars()
            .all(|c| c.is_alphabetic() || c == '_' || c == '°' || c == '%')
    {
        return None;
    }
    Some((sym, pow))
}

/// `base` units times `per` (e.g. the units of ∂/∂x is `m-1`), as a string.
/// Unparsable `base` units are kept verbatim.
pub fn times(base: Option<&str>, per: &Units) -> String {
    match base.map(str::trim).filter(|s| !s.is_empty()) {
        None => per.to_string(),
        Some(b) => match Units::parse(b) {
            Some(u) => u.combine(per).to_string(),
            None if per.is_one() => b.to_string(),
            None => format!("({b}) {per}"),
        },
    }
}

/// Common conversions offered in the UI: (from units, to units, scale, offset).
/// `to = from · scale + offset`.
pub const CONVERSIONS: &[(&str, &str, f64, f64)] = &[
    ("K", "degC", 1.0, -273.15),
    ("degC", "K", 1.0, 273.15),
    ("K", "degF", 1.8, -459.67),
    ("Pa", "hPa", 0.01, 0.0),
    ("hPa", "Pa", 100.0, 0.0),
    ("m s-1", "km h-1", 3.6, 0.0),
    ("m s-1", "knot", 1.943_844_492_440_6, 0.0),
    ("kg m-2 s-1", "mm day-1", 86400.0, 0.0),
    ("kg m-2 s-1", "mm h-1", 3600.0, 0.0),
    ("m", "km", 0.001, 0.0),
    ("m", "mm", 1000.0, 0.0),
    ("m2 s-2", "m", 1.0 / 9.80665, 0.0), // geopotential → geopotential height
    ("s-1", "1e-5 s-1", 1e5, 0.0),
    ("s-1", "day-1", 86400.0, 0.0),
    ("kg kg-1", "g kg-1", 1000.0, 0.0),
    ("1", "%", 100.0, 0.0),
];

/// Conversions that apply to a variable with `units`.
pub fn conversions_for(units: Option<&str>) -> Vec<(&'static str, f64, f64)> {
    let Some(u) = units.and_then(Units::parse) else {
        return vec![];
    };
    CONVERSIONS
        .iter()
        .filter(|(from, ..)| Units::parse(from).as_ref() == Some(&u) || aliases(from, &u))
        .map(|(_, to, s, o)| (*to, *s, *o))
        .collect()
}

fn aliases(from: &str, u: &Units) -> bool {
    let s = u.to_string();
    matches!(
        (from, s.as_str()),
        ("degC", "degrees_C" | "degree_C" | "celsius" | "C" | "°C")
            | ("K", "kelvin" | "degK" | "Kelvin")
            | ("m s-1", "meter s-1" | "metre s-1" | "m_s-1")
            | ("1", "fraction" | "0-1")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        for (s, want) in [
            ("m s-1", "m s-1"),
            ("m/s", "m s-1"),
            ("kg m-2 s-1", "kg m-2 s-1"),
            ("W m^-2", "W m-2"),
            ("W m**-2", "W m-2"),
            ("W.m-2", "W m-2"),
            ("m2 s-2", "m2 s-2"),
            ("K", "K"),
            ("1", "1"),
            ("", "1"),
        ] {
            assert_eq!(Units::parse(s).unwrap().to_string(), want, "{s}");
        }
        assert!(Units::parse("days since 2000-01-01").is_none());
        assert!(Units::parse("0.001 kg").is_none());
    }

    #[test]
    fn derived_units() {
        let per_m = Units::symbol("m", -1);
        assert_eq!(times(Some("m s-1"), &per_m), "s-1");
        assert_eq!(times(Some("K"), &per_m), "K m-1");
        assert_eq!(times(Some("K"), &per_m.clone().pow(2)), "K m-2");
        assert_eq!(
            times(Some("K"), &per_m.clone().combine(&Units::symbol("day", -1))),
            "K m-1 day-1"
        );
        assert_eq!(times(None, &per_m), "m-1");
        assert_eq!(times(Some("0.01 K"), &per_m), "(0.01 K) m-1");
        assert_eq!(times(Some("Pa"), &Units::one()), "Pa");
    }

    #[test]
    fn conversions() {
        let c = conversions_for(Some("K"));
        assert!(
            c.iter()
                .any(|(to, s, o)| *to == "degC" && *s == 1.0 && *o == -273.15)
        );
        assert!(conversions_for(Some("m/s")).iter().any(|c| c.0 == "knot"));
        assert!(conversions_for(Some("furlong")).is_empty());
    }
}
