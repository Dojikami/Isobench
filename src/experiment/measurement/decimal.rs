//! Fixed decimal interchange, checked integer arithmetic and one final rounding.
use super::*;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::experiment) struct Format {
    pub unit: String,
    pub precision: u8,
    pub scale: u8,
    pub rounding: Rounding,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::experiment) enum Rounding {
    Exact,
    HalfEven,
    TowardZero,
}
impl Format {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            wire::id(&self.unit)
                && (1..=18).contains(&self.precision)
                && self.scale <= self.precision.min(9),
            "unsupported decimal format"
        );
        Ok(())
    }
    pub fn factor(&self) -> i128 {
        10i128.pow(self.scale.into())
    }
    pub fn parse(&self, s: &str) -> Result<i128> {
        self.validate()?;
        ensure!(s.len() <= 21, "decimal outside precision");
        let unsigned = s.strip_prefix('-').unwrap_or(s);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        ensure!(
            !whole.is_empty()
                && whole
                    .bytes()
                    .chain(fraction.bytes())
                    .all(|c| c.is_ascii_digit())
                && fraction.len() == self.scale as usize,
            "invalid fixed decimal"
        );
        let raw = format!("{whole}{fraction}").parse::<i128>()?;
        let value = if s.starts_with('-') { -raw } else { raw };
        ensure!(self.render(value)? == s, "noncanonical decimal");
        Ok(value)
    }
    fn render(&self, n: i128) -> Result<String> {
        let abs = n.unsigned_abs();
        ensure!(
            abs < 10u128.pow(self.precision.into()),
            "decimal outside precision"
        );
        if self.scale == 0 {
            return Ok(n.to_string());
        }
        let f = self.factor() as u128;
        Ok(format!(
            "{}{}.{:0width$}",
            if n < 0 { "-" } else { "" },
            abs / f,
            abs % f,
            width = self.scale as usize
        ))
    }
    pub fn divide(&self, n: i128, d: i128) -> Result<String> {
        ensure!(d > 0, "invalid denominator");
        let n = n.checked_mul(self.factor()).context("decimal overflow")?;
        let mut q = n / d;
        let r = (n % d).abs();
        match self.rounding {
            Rounding::Exact => ensure!(r == 0, "inexact result"),
            Rounding::HalfEven if r > d - r || (r == d - r && q % 2 != 0) => q += n.signum(),
            _ => {}
        }
        self.render(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_decimal_rounds_once_and_never_uses_binary_floats() -> Result<()> {
        let mut f = Format {
            unit: "joule".into(),
            precision: 18,
            scale: 2,
            rounding: Rounding::HalfEven,
        };
        assert_eq!(f.parse("9007199254740993.21")?, 900719925474099321);
        for s in [
            "01.00",
            "1e-2",
            "1",
            "1.1",
            "0.000",
            "-0.00",
            "+0.00",
            "99999999999999999.00",
        ] {
            assert!(f.parse(s).is_err(), "{s}");
        }
        assert_eq!(f.divide(-125, 1000)?, "-0.12");
        assert_eq!(f.divide(135, 1000)?, "0.14");
        f.rounding = Rounding::Exact;
        assert!(f.divide(1, 3).is_err());
        assert!(f.divide(i128::MAX, 2).is_err());
        Ok(())
    }
}
