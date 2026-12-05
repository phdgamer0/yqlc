//! Exact arithmetic on Decimal literals, so constant Decimal expressions are computed correctly at
//! compile time even on databases (SQLite) that only have floating point.

/// `mantissa * 10^-scale`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dec {
    mantissa: i128,
    scale: u32,
}

/// Larger scales are left to the database rather than risking overflow.
const MAX_SCALE: u32 = 30;

impl Dec {
    pub fn parse(s: &str) -> Option<Dec> {
        let (neg, digits) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
        if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let scale = u32::try_from(frac.len()).ok().filter(|s| *s <= MAX_SCALE)?;
        // parsed with its sign: `i128::MIN` has no positive counterpart to negate
        let m: i128 = format!("{}{int}{frac}", if neg { "-" } else { "" }).parse().ok()?;
        Some(Dec { mantissa: m, scale })
    }

    fn rescale(self, scale: u32) -> Option<i128> {
        self.mantissa.checked_mul(10i128.checked_pow(scale.checked_sub(self.scale)?)?)
    }

    pub fn checked_add(self, o: Dec) -> Option<Dec> {
        let scale = self.scale.max(o.scale);
        Some(Dec { mantissa: self.rescale(scale)?.checked_add(o.rescale(scale)?)?, scale })
    }

    pub fn checked_sub(self, o: Dec) -> Option<Dec> {
        self.checked_add(o.checked_neg()?)
    }

    pub fn checked_mul(self, o: Dec) -> Option<Dec> {
        let scale = self.scale + o.scale;
        if scale > MAX_SCALE {
            return None;
        }
        Some(Dec { mantissa: self.mantissa.checked_mul(o.mantissa)?, scale })
    }

    /// Exact quotient, or `None` when it has no finite decimal expansion within `MAX_SCALE` digits
    /// (`1 / 3`), when dividing by zero, or on overflow.
    pub fn checked_div(self, o: Dec) -> Option<Dec> {
        // self / o = (m1 * 10^s2) / (m2 * 10^s1)
        let mut num = self.mantissa.checked_mul(10i128.checked_pow(o.scale)?)?;
        let den = o.mantissa.checked_mul(10i128.checked_pow(self.scale)?)?;
        if den == 0 {
            return None;
        }
        for scale in 0..=MAX_SCALE {
            if num % den == 0 {
                return Some(Dec { mantissa: num / den, scale });
            }
            num = num.checked_mul(10)?;
        }
        None
    }

    pub fn checked_neg(self) -> Option<Dec> {
        Some(Dec { mantissa: self.mantissa.checked_neg()?, scale: self.scale })
    }

    /// Text form keeping the scale, e.g. `0.30`, `-12`, `0.001`.
    pub fn to_text(self) -> String {
        let digits = self.mantissa.unsigned_abs().to_string();
        let sign = if self.mantissa < 0 { "-" } else { "" };
        let s = self.scale as usize;
        if s == 0 {
            return format!("{sign}{digits}");
        }
        let padded = format!("{digits:0>width$}", width = s + 1);
        let (int, frac) = padded.split_at(padded.len() - s);
        format!("{sign}{int}.{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Dec {
        Dec::parse(s).unwrap()
    }

    #[test]
    fn exact_arithmetic() {
        assert_eq!(d("0.1").checked_add(d("0.2")).unwrap().to_text(), "0.3");
        assert_eq!(d("0.99").checked_mul(d("3")).unwrap().to_text(), "2.97");
        assert_eq!(d("1").checked_sub(d("1.005")).unwrap().to_text(), "-0.005");
        assert_eq!(d("-0.5").checked_neg().unwrap().to_text(), "0.5");
        assert_eq!(d("0.001").to_text(), "0.001");
        assert_eq!(d("12").to_text(), "12");
        assert_eq!(d("1").checked_div(d("4")).unwrap().to_text(), "0.25");
        assert_eq!(d("10").checked_div(d("0.5")).unwrap().to_text(), "20");
        assert_eq!(d("-0.3").checked_div(d("0.03")).unwrap().to_text(), "-10");
        assert_eq!(d("7.5").checked_div(d("-2")).unwrap().to_text(), "-3.75");
        assert!(d("1").checked_div(d("3")).is_none());
        assert!(d("1").checked_div(d("0")).is_none());
    }

    #[test]
    fn i128_min_round_trips() {
        let m = d("-85070591730234615865843651857942052864").checked_mul(d("2")).unwrap();
        assert_eq!(m.mantissa, i128::MIN);
        assert_eq!(Dec::parse(&m.to_text()), Some(m));
    }

    #[test]
    fn refuses_instead_of_overflowing() {
        let big = d("99999999999999999999999999999999999");
        assert!(big.checked_mul(big).is_none());
        assert!(Dec::parse("1.0000000000000000000000000000001").is_none());
        assert!(Dec::parse("1e5").is_none());
    }
}
