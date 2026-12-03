//! `laravel::json`, which the `laravel-rust` package documents.

use std::fmt::LowerExp;
use std::io;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::ser::Formatter;

/// A [`serde_json`] formatter that prints floats as PHP's `json_encode` prints them, and
/// everything else as [`CompactFormatter`](serde_json::ser::CompactFormatter) does.
///
/// A whole float has no fraction, so `3500.0` prints as `3500`. Other floats print their
/// shortest round-trip digits, as with PHP's default `serialize_precision` of `-1`, and
/// switch to an exponent below `0.0001` and from `1e17`, as in `1.0e-5` and `1.0e+20`.
///
/// ```
/// use laravel::json::PhpFormatter;
/// use serde::Serialize;
///
/// let mut json = Vec::new();
/// let mut serializer = serde_json::Serializer::with_formatter(&mut json, PhpFormatter);
/// [3500.0, 10.5, 0.000_01].serialize(&mut serializer).unwrap();
///
/// assert_eq!(String::from_utf8(json).unwrap(), "[3500,10.5,1.0e-5]");
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct PhpFormatter;

impl Formatter for PhpFormatter {
    fn write_f32<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        let (negative, digits, exponent) = shortest_digits(value);

        write_php_float(writer, negative, &digits, exponent)
    }

    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        let (negative, digits, exponent) = shortest_digits(value);
        let digits = ties_to_even(value, digits, exponent);

        write_php_float(writer, negative, &digits, exponent)
    }
}

fn shortest_digits(value: impl LowerExp) -> (bool, String, i32) {
    let scientific = format!("{value:e}");
    let unsigned = scientific.trim_start_matches('-');
    let (mantissa, exponent) = unsigned.split_once('e').unwrap_or((unsigned, "0"));

    (
        unsigned.len() < scientific.len(),
        mantissa.replace('.', ""),
        exponent.parse().unwrap_or_default(),
    )
}

fn ties_to_even(value: f64, digits: String, exponent: i32) -> String {
    let Some(last) = digits.bytes().last().filter(|last| last % 2 == 1) else {
        return digits;
    };
    let kept = &digits[..digits.len() - 1];

    for neighbor in [last - 1, last + 1].into_iter().filter(u8::is_ascii_digit) {
        let candidate = format!("{kept}{}", char::from(neighbor));
        let parsed = format!("{}.{}e{exponent}", &candidate[..1], &candidate[1..]).parse::<f64>();

        if parsed.is_ok_and(|parsed| parsed == value) {
            let lower = if neighbor < last { &candidate } else { &digits };
            let exact = format!("{:.800e}", value.abs());
            let exact = exact
                .split_once('e')
                .map_or("", |(mantissa, _)| mantissa)
                .replace('.', "");

            if exact.trim_end_matches('0') == format!("{lower}5") {
                return candidate;
            }
        }
    }

    digits
}

fn write_php_float<W: ?Sized + io::Write>(
    writer: &mut W,
    negative: bool,
    digits: &str,
    exponent: i32,
) -> io::Result<()> {
    let point = exponent + 1;

    if negative {
        writer.write_all(b"-")?;
    }

    if !(-3..=17).contains(&point) {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };

        return write!(writer, "{first}.{rest}e{exponent_sign}{}", exponent.unsigned_abs());
    }

    match usize::try_from(point) {
        Ok(0) | Err(_) => write!(
            writer,
            "0.{:0<width$}{digits}",
            "",
            width = point.unsigned_abs() as usize
        ),
        Ok(point) if point >= digits.len() => write!(writer, "{digits}{:0<width$}", "", width = point - digits.len()),
        Ok(point) => write!(writer, "{}.{}", &digits[..point], &digits[point..]),
    }
}

/// Serializes an `f64` field as PHP's `json_encode` prints it when the float is whole: as an
/// integer, so `3500.0` is `3500` rather than `3500.0`.
///
/// Use it with `#[serde(with = "laravel::json::php_float")]`, or with
/// `#[serde(with = "laravel::json::php_float::option")]` on an `Option<f64>`. A float with a
/// fraction, or one past `1e17`, serializes as a float. Deserializing reads any number.
///
/// ```
/// #[derive(serde::Serialize)]
/// struct Invoice {
///     #[serde(with = "laravel::json::php_float")]
///     total: f64,
///     #[serde(with = "laravel::json::php_float::option")]
///     discount: Option<f64>,
/// }
///
/// let invoice = Invoice { total: 3500.0, discount: Some(12.5) };
///
/// assert_eq!(serde_json::to_string(&invoice).unwrap(), r#"{"total":3500,"discount":12.5}"#);
/// ```
pub mod php_float {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    /// Serializes the float as an integer when it's whole.
    ///
    /// # Errors
    ///
    /// Fails when the serializer fails.
    pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        match whole(*value) {
            Some(integer) => serializer.serialize_i64(integer),
            None => serializer.serialize_f64(*value),
        }
    }

    /// Deserializes any number as an `f64`.
    ///
    /// # Errors
    ///
    /// Fails when the value isn't a number.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        f64::deserialize(deserializer)
    }

    fn whole(value: f64) -> Option<i64> {
        (value.fract() == 0.0 && value.abs() < 1e17).then_some(value as i64)
    }

    struct PhpFloat(f64);

    impl Serialize for PhpFloat {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serialize(&self.0, serializer)
        }
    }

    /// The same for an `Option<f64>` field, which serializes `None` as `null`.
    pub mod option {
        use super::{Deserialize, Deserializer, PhpFloat, Serializer};

        /// Serializes the float as an integer when it's whole, and `None` as `null`.
        ///
        /// # Errors
        ///
        /// Fails when the serializer fails.
        pub fn serialize<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
            match value {
                Some(value) => serializer.serialize_some(&PhpFloat(*value)),
                None => serializer.serialize_none(),
            }
        }

        /// Deserializes any number as an `f64`, and `null` as `None`.
        ///
        /// # Errors
        ///
        /// Fails when the value is neither a number nor `null`.
        pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
            Option::<f64>::deserialize(deserializer)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::Serialize;

    use super::PhpFormatter;

    fn php(value: impl Serialize) -> String {
        let mut json = Vec::new();
        value
            .serialize(&mut serde_json::Serializer::with_formatter(&mut json, PhpFormatter))
            .unwrap();
        String::from_utf8(json).unwrap()
    }

    #[test]
    fn floats_print_as_php_json_encode_prints_them() {
        for (value, expected) in [
            (3500.0, "3500"),
            (10.5, "10.5"),
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (-2.0, "-2"),
            (0.1, "0.1"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (123_456_789.125, "123456789.125"),
            (1e14, "100000000000000"),
            (1e15, "1000000000000000"),
            (2.5e15, "2500000000000000"),
            (9_007_199_254_740_993.0, "9007199254740992"),
            (1e16, "10000000000000000"),
            (1e17, "1.0e+17"),
            (123_456_789_012_345_678.0, "1.2345678901234568e+17"),
            (1e20, "1.0e+20"),
            (1e21, "1.0e+21"),
            (1.5e300, "1.5e+300"),
            (0.0001, "0.0001"),
            (0.000_01, "1.0e-5"),
            (-0.000_01, "-1.0e-5"),
            (1e-7, "1.0e-7"),
            (1.5e-7, "1.5e-7"),
        ] {
            assert_eq!(php(value), expected, "{value:?}");
        }
    }

    #[test]
    fn digits_halfway_between_two_shortest_choices_round_to_even_as_php_does() {
        assert_eq!(php(642_024_940_186_666.3), "642024940186666.2");
        assert_eq!(php(2_126_799_123_189_912.3), "2126799123189912.2");
        assert_eq!(php(642_024_940_186_666.5), "642024940186666.5");
    }

    #[test]
    fn floats_that_json_cant_hold_print_as_null() {
        assert_eq!(php([f64::NAN, f64::INFINITY]), "[null,null]");
    }

    #[test]
    fn single_precision_floats_print_their_own_shortest_digits() {
        assert_eq!(php([0.1_f32, 2.0_f32]), "[0.1,2]");
    }

    #[test]
    fn everything_else_prints_as_compact_json() {
        assert_eq!(
            php(serde_json::json!({ "count": 3, "name": "Taylor", "tags": [true, null] })),
            r#"{"count":3,"name":"Taylor","tags":[true,null]}"#
        );
    }

    #[derive(Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Invoice {
        #[serde(with = "super::php_float")]
        total: f64,
        #[serde(with = "super::php_float::option")]
        discount: Option<f64>,
    }

    #[test]
    fn whole_float_fields_serialize_as_integers() {
        for (invoice, expected) in [
            (
                Invoice {
                    total: 3500.0,
                    discount: Some(250.0),
                },
                r#"{"total":3500,"discount":250}"#,
            ),
            (
                Invoice {
                    total: -0.0,
                    discount: None,
                },
                r#"{"total":0,"discount":null}"#,
            ),
            (
                Invoice {
                    total: 10.5,
                    discount: Some(0.25),
                },
                r#"{"total":10.5,"discount":0.25}"#,
            ),
            (
                Invoice {
                    total: 1e20,
                    discount: None,
                },
                r#"{"total":1e+20,"discount":null}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&invoice).unwrap(), expected);
        }
    }

    #[test]
    fn float_fields_read_any_number() {
        let invoice: Invoice = serde_json::from_str(r#"{"total":3500,"discount":2.5}"#).unwrap();

        assert_eq!(
            invoice,
            Invoice {
                total: 3500.0,
                discount: Some(2.5)
            }
        );
    }
}
