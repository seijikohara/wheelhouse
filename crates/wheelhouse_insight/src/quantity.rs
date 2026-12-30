//! The amounts of resources, such as `100m` and `1Gi`.

use std::{
    iter::Sum,
    ops::{Add, AddAssign, Sub},
    str::FromStr,
};

/// The smallest unit that Kubernetes stores is one billionth.
const NANOS: i128 = 1_000_000_000;

/// The decimal places of [`NANOS`].
const NANO_DIGITS: i32 = 9;

/// The suffixes with a power of 1024.
const BINARY_SUFFIXES: [&str; 6] = ["Ki", "Mi", "Gi", "Ti", "Pi", "Ei"];

/// The suffixes with a power of ten.
const DECIMAL_SUFFIXES: [(&str, i32); 10] = [
    ("n", -9),
    ("u", -6),
    ("m", -3),
    ("", 0),
    ("k", 3),
    ("M", 6),
    ("G", 9),
    ("T", 12),
    ("P", 15),
    ("E", 18),
];

/// An amount of a resource, such as CPU cores or bytes.
///
/// The calculation is exact, and `1000m` equals `1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quantity {
    nanos: i128,
}

/// A text is not an amount in the notation of Kubernetes.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a quantity. Use a form such as 500m, 2, or 1Gi")]
pub struct ParseQuantityError(String);

impl Quantity {
    /// Returns the amount in whole units, such as cores or bytes.
    pub fn as_f64(self) -> f64 {
        self.nanos as f64 / NANOS as f64
    }

    /// Returns the part of a total, where 1.0 is everything. Returns `None` if the
    /// total is not positive.
    pub fn fraction_of(self, total: Self) -> Option<f64> {
        (total.nanos > 0).then_some(self.nanos as f64 / total.nanos as f64)
    }

    /// Returns the amount in the notation of manifests.
    ///
    /// The name of the resource selects the unit: `250m` for `cpu`, `1.5Gi` for
    /// `memory` and for storage, and a plain number for the rest.
    pub fn display(self, resource: &str) -> String {
        if resource == "cpu" {
            self.display_cpu()
        } else if resource.contains("memory")
            || resource.contains("storage")
            || resource.starts_with("hugepages-")
        {
            self.display_bytes()
        } else {
            decimal(self.as_f64())
        }
    }

    fn display_cpu(self) -> String {
        if self.nanos.abs() < NANOS {
            // A small use rounds up, as in `kubectl top`, so it never looks like zero.
            let nanos_per_milli = NANOS / 1000;
            let millis = self.nanos.div_euclid(nanos_per_milli)
                + i128::from(self.nanos.rem_euclid(nanos_per_milli) > 0);
            match millis {
                0 => "0".to_owned(),
                1000 => "1".to_owned(),
                _ => format!("{millis}m"),
            }
        } else {
            decimal(self.as_f64())
        }
    }

    fn display_bytes(self) -> String {
        let mut amount = self.as_f64();
        let mut suffix = "";
        for next in BINARY_SUFFIXES {
            if amount.abs() < 1024.0 {
                break;
            }
            amount /= 1024.0;
            suffix = next;
        }
        format!("{}{suffix}", decimal(amount))
    }
}

/// Formats a number with two decimal places at most.
fn decimal(number: f64) -> String {
    let text = format!("{number:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl FromStr for Quantity {
    type Err = ParseQuantityError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse(text.trim())
            .map(|nanos| Self { nanos })
            .ok_or_else(|| ParseQuantityError(text.to_owned()))
    }
}

/// Returns the amount in billionths. Returns `None` for a wrong notation, and for
/// a number that is too large.
fn parse(text: &str) -> Option<i128> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = text
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(text.len());
    let (number, suffix) = text.split_at(end);
    let (whole, decimals) = number.split_once('.').unwrap_or((number, ""));
    // The conversion also fails for an empty text and for a second dot.
    let digits: i128 = format!("{whole}{decimals}").parse().ok()?;
    let scale = NANO_DIGITS.checked_sub(i32::try_from(decimals.len()).ok()?)?;

    let nanos = if let Some(power) = BINARY_SUFFIXES.iter().position(|known| *known == suffix) {
        let factor = 1_i128 << (10 * (power + 1));
        scale_by_ten(digits.checked_mul(factor)?, scale)?
    } else {
        let exponent = DECIMAL_SUFFIXES
            .iter()
            .find(|(known, _)| *known == suffix)
            .map(|(_, exponent)| *exponent)
            .or_else(|| suffix.strip_prefix(['e', 'E'])?.parse().ok())?;
        scale_by_ten(digits, scale.checked_add(exponent)?)?
    };
    Some(sign * nanos)
}

/// Multiplies a number by a power of ten. A remainder rounds up, as in Kubernetes.
fn scale_by_ten(number: i128, exponent: i32) -> Option<i128> {
    let factor = 10_i128.checked_pow(exponent.unsigned_abs());
    if exponent >= 0 {
        number.checked_mul(factor?)
    } else {
        // A larger divisor than the type can hold leaves only the remainder.
        let factor = factor.unwrap_or(i128::MAX);
        Some(number / factor + i128::from(number % factor > 0))
    }
}

impl Add for Quantity {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            nanos: self.nanos.saturating_add(other.nanos),
        }
    }
}

impl AddAssign for Quantity {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Quantity {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            nanos: self.nanos.saturating_sub(other.nanos),
        }
    }
}

impl Sum for Quantity {
    fn sum<I: Iterator<Item = Self>>(quantities: I) -> Self {
        quantities.fold(Self::default(), Add::add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quantity(text: &str) -> Quantity {
        text.parse().unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn equal_amounts_in_other_notations_are_equal() {
        for (left, right) in [
            ("1", "1000m"),
            ("0.1", "100m"),
            ("1Gi", "1024Mi"),
            ("1.5Gi", "1536Mi"),
            ("1k", "1000"),
            ("1E", "1e18"),
            ("1e3", "1E+3"),
            ("5e-1", "500m"),
            ("+2", "2."),
            (".5", "500000u"),
            ("-1", "-1000m"),
        ] {
            assert_eq!(quantity(left), quantity(right), "{left} {right}");
        }
        assert!(quantity("1M") < quantity("1Mi"));
        assert!(quantity("-1") < quantity("0"));
    }

    #[test]
    fn amounts_below_the_smallest_unit_round_up() {
        assert_eq!(quantity("0.1n"), quantity("1n"));
        assert_eq!(quantity("1e-99"), quantity("1n"));
        assert_eq!(quantity("0e-99"), quantity("0"));
    }

    #[test]
    fn other_texts_are_not_quantities() {
        for text in [
            "",
            " ",
            ".",
            "-",
            "m",
            "1.2.3",
            "1Kb",
            "1 Gi",
            "1ki",
            "0x1",
            "1e",
            "1e1.5",
            "--1",
            "1e99",
            "99999999999999999999999999999999999999999",
        ] {
            assert!(text.parse::<Quantity>().is_err(), "{text}");
        }
        assert_eq!(
            "1Kb".parse::<Quantity>().unwrap_err().to_string(),
            "`1Kb` is not a quantity. Use a form such as 500m, 2, or 1Gi"
        );
    }

    #[test]
    fn the_display_uses_the_unit_of_the_resource() {
        for (text, resource, expected) in [
            ("0", "cpu", "0"),
            ("0.25", "cpu", "250m"),
            ("12345678n", "cpu", "13m"),
            ("999999999n", "cpu", "1"),
            ("1500m", "cpu", "1.5"),
            ("4", "cpu", "4"),
            ("1073741824", "memory", "1Gi"),
            ("1536Mi", "memory", "1.5Gi"),
            ("512", "ephemeral-storage", "512"),
            ("100Gi", "requests.storage", "100Gi"),
            ("2048Mi", "hugepages-2Mi", "2Gi"),
            ("2", "nvidia.com/gpu", "2"),
            ("110", "pods", "110"),
        ] {
            assert_eq!(quantity(text).display(resource), expected, "{text}");
        }
    }

    #[test]
    fn amounts_add_up() {
        let total: Quantity = ["100m", "0.2", "700m"].map(quantity).into_iter().sum();
        assert_eq!(total, quantity("1"));
        assert_eq!(total - quantity("250m"), quantity("750m"));
        assert_eq!(quantity("256Mi").fraction_of(quantity("1Gi")), Some(0.25));
        assert_eq!(quantity("1").fraction_of(quantity("0")), None);
    }
}
