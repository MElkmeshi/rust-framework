//! Laravel's JSON form of a timestamp, for serde's `with` and `serialize_with` attributes.

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serializer};

const FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.6fZ";

/// A `Timestamp` field in Laravel's JSON form, such as `"2026-10-05T14:30:00.000000Z"`.
///
/// Laravel writes a model's dates in UTC with six fractional digits, so a `#[model]` writes its
/// `Timestamp` columns this way without any attribute. Use this module on the `Timestamp` fields
/// of your own response structs to give clients the same form. It reads any RFC 3339 timestamp.
///
/// ```
/// use laravel::time::Timestamp;
/// use serde::Serialize;
///
/// #[derive(Serialize)]
/// struct Event {
///     #[serde(with = "laravel::time::json::required")]
///     starts_at: Timestamp,
/// }
///
/// let event = Event { starts_at: "2026-10-05T14:30:00Z".parse().unwrap() };
///
/// assert_eq!(
///     serde_json::to_string(&event).unwrap(),
///     r#"{"starts_at":"2026-10-05T14:30:00.000000Z"}"#,
/// );
/// ```
pub mod required {
    use super::{Deserialize, Deserializer, FORMAT, Serializer, Timestamp};

    /// Writes the timestamp in UTC with six fractional digits.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(timestamp: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&timestamp.strftime(FORMAT))
    }

    /// Reads an RFC 3339 timestamp.
    ///
    /// # Errors
    ///
    /// Returns the deserializer's error, or an error for text that isn't a timestamp.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        Timestamp::deserialize(deserializer)
    }
}

/// An `Option<Timestamp>` field in Laravel's JSON form, with `None` as `null`.
///
/// ```
/// use laravel::time::Timestamp;
/// use serde::Serialize;
///
/// #[derive(Serialize)]
/// struct Invitation {
///     #[serde(with = "laravel::time::json::optional")]
///     accepted_at: Option<Timestamp>,
/// }
///
/// let invitation = Invitation { accepted_at: None };
///
/// assert_eq!(serde_json::to_string(&invitation).unwrap(), r#"{"accepted_at":null}"#);
/// ```
pub mod optional {
    use super::{Deserialize, Deserializer, Serializer, Timestamp, required};

    /// Writes the timestamp in UTC with six fractional digits, or `None` as `null`.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(timestamp: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
        match timestamp {
            Some(timestamp) => serializer.serialize_some(&Laravel(*timestamp)),
            None => serializer.serialize_none(),
        }
    }

    /// Reads an RFC 3339 timestamp, or `null` as `None`.
    ///
    /// # Errors
    ///
    /// Returns the deserializer's error, or an error for text that isn't a timestamp.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Timestamp>, D::Error> {
        Option::<Timestamp>::deserialize(deserializer)
    }

    struct Laravel(Timestamp);

    impl serde::Serialize for Laravel {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            required::serialize(&self.0, serializer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(timestamp: &str) -> String {
        let timestamp: Timestamp = timestamp.parse().unwrap();
        required::serialize(&timestamp, serde_json::value::Serializer)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn timestamps_are_written_in_utc_with_six_fractional_digits() {
        for (timestamp, json) in [
            ("2026-12-03T17:12:38Z", "2026-12-03T17:12:38.000000Z"),
            ("2026-12-03T17:12:38.5Z", "2026-12-03T17:12:38.500000Z"),
            ("2026-12-03T17:12:38.123456789Z", "2026-12-03T17:12:38.123456Z"),
            ("2026-12-03T12:12:38-05:00", "2026-12-03T17:12:38.000000Z"),
            ("1970-01-01T00:00:00Z", "1970-01-01T00:00:00.000000Z"),
        ] {
            assert_eq!(written(timestamp), json, "{timestamp}");
        }
    }

    #[test]
    fn optional_timestamps_write_none_as_null() {
        let timestamp: Timestamp = "2026-12-03T17:12:38Z".parse().unwrap();

        assert_eq!(
            optional::serialize(&Some(timestamp), serde_json::value::Serializer).unwrap(),
            serde_json::json!("2026-12-03T17:12:38.000000Z")
        );
        assert_eq!(
            optional::serialize(&None, serde_json::value::Serializer).unwrap(),
            serde_json::Value::Null
        );
    }

    #[test]
    fn laravel_timestamps_read_back() {
        let read = |json: &str| optional::deserialize(&mut serde_json::Deserializer::from_str(json)).unwrap();

        assert_eq!(
            read(r#""2026-12-03T17:12:38.000000Z""#),
            Some("2026-12-03T17:12:38Z".parse().unwrap())
        );
        assert_eq!(read("null"), None);
    }
}
