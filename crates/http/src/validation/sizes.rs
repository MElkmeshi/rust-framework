//! Laravel's `min`, `max`, `size`, and `between` rules, which measure a value as a number, a
//! count of items, a file's kilobytes, or a length of text, depending on the field.

use std::cmp::Ordering;

use serde_json::Value;

use super::Field;
use super::collections::raw_or_decoded_item_count;
use super::decoded::Decoded;
use super::messages::Message;
use super::numeric::{Decimal, Number};
use crate::http::UploadedFile;
use crate::http::input::InputValue;

/// What a field's size measures, which also picks the unit its message names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Measure {
    Numeric,
    Array,
    File,
    String,
}

pub(super) fn min(field: &Field<'_>, min: &Number) -> Option<Message> {
    let valid = compare(field, min).is_some_and(Ordering::is_ge);
    (!valid)
        .then(|| message(field, ["min.numeric", "min.array", "min.file", "min.string"]).with("min", min.to_string()))
}

pub(super) fn max(field: &Field<'_>, max: &Number) -> Option<Message> {
    let valid = compare(field, max).is_some_and(Ordering::is_le);
    (!valid)
        .then(|| message(field, ["max.numeric", "max.array", "max.file", "max.string"]).with("max", max.to_string()))
}

pub(super) fn size(field: &Field<'_>, size: &Number) -> Option<Message> {
    let valid = compare(field, size).is_some_and(Ordering::is_eq);
    (!valid).then(|| {
        message(field, ["size.numeric", "size.array", "size.file", "size.string"]).with("size", size.to_string())
    })
}

pub(super) fn between(field: &Field<'_>, min: &Number, max: &Number) -> Option<Message> {
    let valid = compare(field, min).is_some_and(Ordering::is_ge) && compare(field, max).is_some_and(Ordering::is_le);
    (!valid).then(|| {
        message(
            field,
            ["between.numeric", "between.array", "between.file", "between.string"],
        )
        .with("min", min.to_string())
        .with("max", max.to_string())
    })
}

fn compare(field: &Field<'_>, bound: &Number) -> Option<Ordering> {
    bound.compared_with(&size_of(field)?)
}

fn message(field: &Field<'_>, [numeric, array, file, string]: [&'static str; 4]) -> Message {
    Message::rule(match measure(field) {
        Measure::Numeric => numeric,
        Measure::Array => array,
        Measure::File => file,
        Measure::String => string,
    })
}

/// The unit Laravel's `getAttributeType` picks: a number for a numeric field, items for an array
/// field, kilobytes for an uploaded file, and characters otherwise.
fn measure(field: &Field<'_>) -> Measure {
    let numeric = matches!(
        field.decoded,
        Decoded::Int(_) | Decoded::UInt(_) | Decoded::F32(_) | Decoded::F64(_) | Decoded::Decimal(_)
    ) || field.field_rules.iter().any(super::Rule::declares_number);
    let array = matches!(
        field.decoded,
        Decoded::List(_) | Decoded::Set(_) | Decoded::Map(_) | Decoded::Struct(_)
    ) || field.field_rules.iter().any(super::Rule::declares_array);
    if numeric {
        Measure::Numeric
    } else if array {
        Measure::Array
    } else if uploaded_file(field).is_some() {
        Measure::File
    } else {
        Measure::String
    }
}

/// The size Laravel's `getSize` measures: the number itself for a numeric field with a numeric
/// value, the count of an array's entries, a file's kilobytes, or else the characters of the
/// value's text.
fn size_of(field: &Field<'_>) -> Option<Decimal> {
    if measure(field) == Measure::Numeric
        && let Some(number) = field.decoded.as_rule_decimal()
    {
        return Some(number);
    }
    if let Some(count) = raw_or_decoded_item_count(field) {
        return Decimal::parse(&count.to_string());
    }
    if let Some(file) = uploaded_file(field) {
        let bytes = file.size();
        return Decimal::parse(&format!("{}.{:010}", bytes / 1024, (bytes % 1024) * 9_765_625));
    }
    Decimal::parse(&length(field.decoded)?.to_string())
}

fn uploaded_file<'a>(field: &'a Field<'_>) -> Option<&'a UploadedFile> {
    match (field.decoded, field.value) {
        (Decoded::File(file) | Decoded::Raw(InputValue::File(file)), _) | (_, Some(InputValue::File(file))) => {
            Some(file)
        }
        _ => None,
    }
}

/// The number of characters in the value's text, as PHP's `mb_strlen` counts a scalar: `true`
/// is `"1"`, while `false` and null are empty.
fn length(decoded: &Decoded<'_>) -> Option<usize> {
    match decoded {
        Decoded::Missing | Decoded::Null | Decoded::Json(Value::Null) | Decoded::Raw(InputValue::Null) => Some(0),
        Decoded::Bool(value) | Decoded::Json(Value::Bool(value)) | Decoded::Raw(InputValue::Bool(value)) => {
            Some(usize::from(*value))
        }
        other => other.numeric_or_text().map(|text| text.chars().count()),
    }
}
