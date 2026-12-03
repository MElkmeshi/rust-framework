//! How the framework's driver tables store a time, so the stores work with the tables of both the
//! framework's migrations and Laravel's.

use jiff::Timestamp;

use super::{AnyConnection, Value};
use crate::error::Result;

/// How a table stores one of its times. The framework's migrations create `timestamp` columns,
/// and Laravel's `sessions` and `cache` migrations create integer columns of Unix seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimeColumn {
    Timestamp,
    UnixSeconds,
}

impl TimeColumn {
    /// Read how `table` stores `column`. A table or column that doesn't exist reads as a timestamp.
    pub(crate) async fn detect(connection: &AnyConnection, table: &str, column: &str) -> Result<Self> {
        let columns = connection.schema().columns(table).await?;
        let integer = columns
            .iter()
            .any(|found| found.name.eq_ignore_ascii_case(column) && is_integer(&found.type_name));

        Ok(if integer { Self::UnixSeconds } else { Self::Timestamp })
    }

    /// The value that stores `time` in the column, or compares with it. Unix seconds round down,
    /// as PHP's `time()` does.
    pub(crate) fn value(self, time: Timestamp) -> Value<'static> {
        match self {
            Self::Timestamp => Value::Timestamp(Some(time)),
            Self::UnixSeconds => Value::BigInteger(Some(time.as_second())),
        }
    }

    /// The fractional digits of a second the column keeps, given the connection's
    /// `time_precision`.
    pub(crate) fn precision(self, time_precision: u8) -> u8 {
        match self {
            Self::Timestamp => time_precision,
            Self::UnixSeconds => 0,
        }
    }
}

/// Whether a type name that [`Schema::columns`](super::schema::Schema::columns) reports holds whole
/// numbers, such as MySQL's `int unsigned`, PostgreSQL's `bigint`, or SQLite's `INTEGER`.
fn is_integer(type_name: &str) -> bool {
    let base = type_name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();

    matches!(
        base.as_str(),
        "int" | "integer" | "tinyint" | "smallint" | "mediumint" | "bigint" | "int2" | "int4" | "int8"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_types_of_every_driver_hold_unix_seconds() {
        for type_name in [
            "int",
            "int(11)",
            "int unsigned",
            "bigint unsigned",
            "integer",
            "INTEGER",
            "bigint",
        ] {
            assert!(is_integer(type_name), "{type_name}");
        }
        for type_name in [
            "datetime(6)",
            "timestamp(6) without time zone",
            "interval",
            "point",
            "TEXT",
            "",
        ] {
            assert!(!is_integer(type_name), "{type_name}");
        }
    }

    #[test]
    fn unix_seconds_round_down_and_drop_the_precision() {
        let time: Timestamp = "2026-10-12T12:00:00.75Z".parse().unwrap();

        assert_eq!(
            TimeColumn::UnixSeconds.value(time),
            Value::BigInteger(Some(1_791_806_400))
        );
        assert_eq!(TimeColumn::Timestamp.value(time), Value::Timestamp(Some(time)));
        assert_eq!(TimeColumn::UnixSeconds.precision(6), 0);
        assert_eq!(TimeColumn::Timestamp.precision(6), 6);
    }
}
