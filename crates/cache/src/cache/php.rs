//! Values in the format of PHP's `serialize()`, which Laravel's cache stores keep.
//!
//! The format holds null, booleans, integers, floats, byte strings, and arrays, which are lists or
//! maps with integer and string keys. Objects, enums, and references aren't supported.

use std::fmt;

use serde::de::{self, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::ser::{self, Serialize};

/// A value in PHP's `serialize()` format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Unsigned(u64),
    Float(f64),
    String(Vec<u8>),
    Array(Vec<(Key, Value)>),
    Numeric(String),
}

/// A key of a PHP array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Key {
    Int(i64),
    String(Vec<u8>),
}

/// Why a value can't be written in, or read from, PHP's `serialize()` format.
#[derive(Debug)]
pub(crate) struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

type Result<T, E = Error> = std::result::Result<T, E>;

/// Encode a value as PHP's `serialize()` does. With `numbers_unserialized`, an integer or a finite
/// float is written as its digits instead, as Laravel's Redis store keeps numbers.
pub(crate) fn encode(value: &impl Serialize, numbers_unserialized: bool) -> Result<String> {
    let value = value.serialize(ValueSerializer)?;
    let encoded = match value {
        Value::Int(number) if numbers_unserialized => number.to_string(),
        Value::Unsigned(number) if numbers_unserialized => number.to_string(),
        Value::Float(number) if numbers_unserialized && number.is_finite() => float(number),
        value => serialize(&value)?,
    };

    Ok(encoded)
}

/// Decode a value that PHP's `serialize()` wrote, or a numeric string that Laravel's Redis store kept
/// without serializing.
pub(crate) fn decode<T: de::DeserializeOwned>(text: &str) -> Result<T> {
    let value = if is_numeric(text) {
        Value::Numeric(text.to_owned())
    } else {
        unserialize(text)?
    };

    T::deserialize(value)
}

/// Write a value as PHP's `serialize()` does.
///
/// # Errors
///
/// Fails when a string isn't UTF-8, since stores keep text.
pub(crate) fn serialize(value: &Value) -> Result<String> {
    let mut out = Vec::new();
    write(value, &mut out);

    String::from_utf8(out).map_err(|_| Error("a string isn't UTF-8, so it can't be cached".to_owned()))
}

fn write(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"N;"),
        Value::Bool(boolean) => out.extend_from_slice(if *boolean { b"b:1;" } else { b"b:0;" }),
        Value::Int(number) => out.extend_from_slice(format!("i:{number};").as_bytes()),
        Value::Unsigned(number) => out.extend_from_slice(format!("i:{number};").as_bytes()),
        Value::Float(number) => out.extend_from_slice(format!("d:{};", float(*number)).as_bytes()),
        Value::String(bytes) => write_string(bytes, out),
        Value::Numeric(text) => write_string(text.as_bytes(), out),
        Value::Array(entries) => {
            out.extend_from_slice(format!("a:{}:{{", entries.len()).as_bytes());
            for (key, value) in entries {
                match key {
                    Key::Int(number) => out.extend_from_slice(format!("i:{number};").as_bytes()),
                    Key::String(bytes) => write_string(bytes, out),
                }
                write(value, out);
            }
            out.push(b'}');
        }
    }
}

fn write_string(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("s:{}:\"", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\";");
}

/// Format a float as PHP does with its default `serialize_precision` of -1: the shortest digits that
/// read back as the same float, in exponent notation below 1.0E-4 and from 1.0E+17.
pub(crate) fn float(number: f64) -> String {
    if number.is_nan() {
        return "NAN".to_owned();
    }
    if number.is_infinite() {
        return if number > 0.0 { "INF" } else { "-INF" }.to_owned();
    }
    if number == 0.0 {
        return if number.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }

    let scientific = format!("{number:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    let (sign, mantissa) = mantissa
        .strip_prefix('-')
        .map_or(("", mantissa), |mantissa| ("-", mantissa));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();

    if !(-4..17).contains(&exponent) {
        let fraction = if digits.len() > 1 { &digits[1..] } else { "0" };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{}.{fraction}E{exponent_sign}{}",
            &digits[..1],
            exponent.unsigned_abs()
        );
    }

    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }

    let whole = exponent.unsigned_abs() as usize + 1;
    if digits.len() <= whole {
        format!("{sign}{digits}{}", "0".repeat(whole - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
    }
}

/// Whether PHP's `is_numeric()` accepts the text: an optionally signed decimal number with an optional
/// exponent, and optional whitespace around it.
pub(crate) fn is_numeric(text: &str) -> bool {
    let number = text.trim_matches(is_php_whitespace).as_bytes();
    let mut position = usize::from(matches!(number.first(), Some(b'+' | b'-')));
    let digits = |position: &mut usize| {
        let start = *position;
        while number.get(*position).is_some_and(u8::is_ascii_digit) {
            *position += 1;
        }
        *position - start
    };

    let mut count = digits(&mut position);
    if number.get(position) == Some(&b'.') {
        position += 1;
        count += digits(&mut position);
    }
    if count == 0 {
        return false;
    }
    if matches!(number.get(position), Some(b'e' | b'E')) {
        position += 1;
        if matches!(number.get(position), Some(b'+' | b'-')) {
            position += 1;
        }
        if digits(&mut position) == 0 {
            return false;
        }
    }

    position == number.len()
}

const fn is_php_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// Read a value that PHP's `serialize()` wrote.
pub(crate) fn unserialize(text: &str) -> Result<Value> {
    let mut parser = Parser {
        input: text.as_bytes(),
        position: 0,
    };
    let value = parser.value()?;
    if parser.position != parser.input.len() {
        return Err(parser.error("unexpected data after the value"));
    }

    Ok(value)
}

struct Parser<'a> {
    input: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn value(&mut self) -> Result<Value> {
        let Some(&kind) = self.input.get(self.position) else {
            return Err(self.error("expected a value"));
        };
        self.position += 1;

        match kind {
            b'N' => {
                self.expect(b';')?;
                Ok(Value::Null)
            }
            b'b' => {
                self.expect(b':')?;
                match self.until(b';')? {
                    b"0" => Ok(Value::Bool(false)),
                    b"1" => Ok(Value::Bool(true)),
                    _ => Err(self.error("expected a boolean")),
                }
            }
            b'i' => {
                self.expect(b':')?;
                let digits = self.until(b';')?;
                integer(digits).ok_or_else(|| self.error("expected an integer"))
            }
            b'd' => {
                self.expect(b':')?;
                let digits = self.until(b';')?;
                let number = match digits {
                    b"INF" => Some(f64::INFINITY),
                    b"-INF" => Some(f64::NEG_INFINITY),
                    b"NAN" => Some(f64::NAN),
                    digits => std::str::from_utf8(digits)
                        .ok()
                        .filter(|digits| is_numeric(digits))
                        .and_then(|digits| digits.trim_matches(is_php_whitespace).parse().ok()),
                };
                number.map(Value::Float).ok_or_else(|| self.error("expected a float"))
            }
            b's' => {
                let bytes = self.string()?;
                self.expect(b';')?;
                Ok(Value::String(bytes))
            }
            b'a' => {
                self.expect(b':')?;
                let count = self.length()?;
                self.expect(b'{')?;
                let mut entries = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    let key = match self.value()? {
                        Value::Int(number) => Key::Int(number),
                        Value::String(bytes) => Key::String(bytes),
                        _ => return Err(self.error("expected an integer or string key")),
                    };
                    entries.push((key, self.value()?));
                }
                self.expect(b'}')?;
                Ok(Value::Array(entries))
            }
            b'O' | b'C' | b'o' => Err(self.unsupported("a PHP object")),
            b'E' => Err(self.unsupported("a PHP enum")),
            b'r' | b'R' => Err(self.unsupported("a PHP reference")),
            _ => Err(Error(format!(
                "the value isn't in PHP's serialize() format, at byte {}",
                self.position - 1
            ))),
        }
    }

    fn string(&mut self) -> Result<Vec<u8>> {
        self.expect(b':')?;
        let length = self.length()?;
        self.expect(b'"')?;
        let Some(end) = self.position.checked_add(length).filter(|end| *end <= self.input.len()) else {
            return Err(self.error("the string is shorter than its length"));
        };
        let bytes = self.input[self.position..end].to_vec();
        self.position = end;
        self.expect(b'"')?;

        Ok(bytes)
    }

    fn length(&mut self) -> Result<usize> {
        let digits = self.until(b':')?;
        std::str::from_utf8(digits)
            .ok()
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(|| self.error("expected a length"))
    }

    fn until(&mut self, terminator: u8) -> Result<&[u8]> {
        let start = self.position;
        let Some(length) = self.input[start..].iter().position(|byte| *byte == terminator) else {
            return Err(self.error(&format!("expected `{}`", char::from(terminator))));
        };
        self.position = start + length + 1;

        Ok(&self.input[start..start + length])
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.input.get(self.position) != Some(&byte) {
            return Err(self.error(&format!("expected `{}`", char::from(byte))));
        }
        self.position += 1;

        Ok(())
    }

    fn error(&self, message: &str) -> Error {
        Error(format!(
            "{message} at byte {} of the PHP-serialized value",
            self.position
        ))
    }

    fn unsupported(&self, what: &str) -> Error {
        Error(format!(
            "the PHP-serialized value holds {what} at byte {}, which can't be read",
            self.position - 1
        ))
    }
}

/// An integer in PHP's syntax, with an optional sign. One beyond `i64` reads as a `u64` when it fits.
fn integer(digits: &[u8]) -> Option<Value> {
    let digits = std::str::from_utf8(digits).ok()?;
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(digits);
    if unsigned.is_empty() || !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let digits = digits.strip_prefix('+').unwrap_or(digits);
    digits
        .parse()
        .map(Value::Int)
        .ok()
        .or_else(|| digits.parse().map(Value::Unsigned).ok())
}

/// The key PHP stores for a string key: an integer when the string is one in canonical form, such
/// as `"5"` or `"-1"` but not `"05"` or `"-0"`, as PHP arrays do.
fn array_key(text: String) -> Key {
    let canonical = {
        let digits = text.strip_prefix('-').unwrap_or(&text);
        !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && (digits == "0" && !text.starts_with('-') || !digits.starts_with('0'))
    };

    match text.parse() {
        Ok(number) if canonical => Key::Int(number),
        _ => Key::String(text.into_bytes()),
    }
}

struct ValueSerializer;

impl ser::Serializer for ValueSerializer {
    type Ok = Value;
    type Error = Error;
    type SerializeSeq = SeqSerializer;
    type SerializeTuple = SeqSerializer;
    type SerializeTupleStruct = SeqSerializer;
    type SerializeTupleVariant = VariantSerializer<SeqSerializer>;
    type SerializeMap = MapSerializer;
    type SerializeStruct = MapSerializer;
    type SerializeStructVariant = VariantSerializer<MapSerializer>;

    fn serialize_bool(self, value: bool) -> Result<Value> {
        Ok(Value::Bool(value))
    }

    fn serialize_i8(self, value: i8) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_i16(self, value: i16) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_i32(self, value: i32) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_i64(self, value: i64) -> Result<Value> {
        Ok(Value::Int(value))
    }

    fn serialize_i128(self, value: i128) -> Result<Value> {
        i64::try_from(value)
            .map(Value::Int)
            .or_else(|_| u64::try_from(value).map(Value::Unsigned))
            .map_err(|_| Error(format!("{value} is too large for a PHP integer")))
    }

    fn serialize_u8(self, value: u8) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_u16(self, value: u16) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_u32(self, value: u32) -> Result<Value> {
        Ok(Value::Int(value.into()))
    }

    fn serialize_u64(self, value: u64) -> Result<Value> {
        Ok(i64::try_from(value).map_or(Value::Unsigned(value), Value::Int))
    }

    fn serialize_u128(self, value: u128) -> Result<Value> {
        u64::try_from(value)
            .map_err(|_| Error(format!("{value} is too large for a PHP integer")))
            .and_then(|value| self.serialize_u64(value))
    }

    fn serialize_f32(self, value: f32) -> Result<Value> {
        Ok(Value::Float(
            value.to_string().parse().unwrap_or_else(|_| f64::from(value)),
        ))
    }

    fn serialize_f64(self, value: f64) -> Result<Value> {
        Ok(Value::Float(value))
    }

    fn serialize_char(self, value: char) -> Result<Value> {
        Ok(Value::String(value.to_string().into_bytes()))
    }

    fn serialize_str(self, value: &str) -> Result<Value> {
        Ok(Value::String(value.as_bytes().to_vec()))
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<Value> {
        Ok(Value::String(value.to_vec()))
    }

    fn serialize_none(self) -> Result<Value> {
        Ok(Value::Null)
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Value> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Value> {
        Ok(Value::Null)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Value> {
        Ok(Value::Null)
    }

    fn serialize_unit_variant(self, _name: &'static str, _index: u32, variant: &'static str) -> Result<Value> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _name: &'static str, value: &T) -> Result<Value> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Value> {
        Ok(tagged(variant, value.serialize(self)?))
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<SeqSerializer> {
        Ok(SeqSerializer(Vec::with_capacity(len.unwrap_or_default())))
    }

    fn serialize_tuple(self, len: usize) -> Result<SeqSerializer> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqSerializer> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantSerializer<SeqSerializer>> {
        Ok(VariantSerializer {
            variant,
            inner: self.serialize_seq(Some(len))?,
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<MapSerializer> {
        Ok(MapSerializer {
            entries: Vec::with_capacity(len.unwrap_or_default()),
            key: None,
        })
    }

    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<MapSerializer> {
        self.serialize_map(Some(len))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantSerializer<MapSerializer>> {
        Ok(VariantSerializer {
            variant,
            inner: self.serialize_map(Some(len))?,
        })
    }
}

/// An enum variant with data, as a one-entry array keyed by the variant's name, as JSON keeps it.
fn tagged(variant: &str, value: Value) -> Value {
    Value::Array(vec![(Key::String(variant.as_bytes().to_vec()), value)])
}

struct SeqSerializer(Vec<Value>);

impl SeqSerializer {
    fn push<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.0.push(value.serialize(ValueSerializer)?);
        Ok(())
    }

    fn finish(self) -> Value {
        Value::Array(
            (0_i64..)
                .zip(self.0)
                .map(|(index, value)| (Key::Int(index), value))
                .collect(),
        )
    }
}

impl ser::SerializeSeq for SeqSerializer {
    type Ok = Value;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<Value> {
        Ok(self.finish())
    }
}

impl ser::SerializeTuple for SeqSerializer {
    type Ok = Value;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<Value> {
        Ok(self.finish())
    }
}

impl ser::SerializeTupleStruct for SeqSerializer {
    type Ok = Value;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.push(value)
    }

    fn end(self) -> Result<Value> {
        Ok(self.finish())
    }
}

struct MapSerializer {
    entries: Vec<(Key, Value)>,
    key: Option<Key>,
}

impl MapSerializer {
    fn finish(self) -> Value {
        Value::Array(self.entries)
    }
}

impl ser::SerializeMap for MapSerializer {
    type Ok = Value;
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        self.key = Some(key.serialize(KeySerializer)?);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let key = self
            .key
            .take()
            .ok_or_else(|| Error("a map value was serialized before its key".to_owned()))?;
        self.entries.push((key, value.serialize(ValueSerializer)?));
        Ok(())
    }

    fn end(self) -> Result<Value> {
        Ok(self.finish())
    }
}

impl ser::SerializeStruct for MapSerializer {
    type Ok = Value;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<()> {
        self.entries
            .push((array_key(key.to_owned()), value.serialize(ValueSerializer)?));
        Ok(())
    }

    fn end(self) -> Result<Value> {
        Ok(self.finish())
    }
}

struct VariantSerializer<S> {
    variant: &'static str,
    inner: S,
}

impl ser::SerializeTupleVariant for VariantSerializer<SeqSerializer> {
    type Ok = Value;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.inner.push(value)
    }

    fn end(self) -> Result<Value> {
        Ok(tagged(self.variant, self.inner.finish()))
    }
}

impl ser::SerializeStructVariant for VariantSerializer<MapSerializer> {
    type Ok = Value;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, key: &'static str, value: &T) -> Result<()> {
        ser::SerializeStruct::serialize_field(&mut self.inner, key, value)
    }

    fn end(self) -> Result<Value> {
        Ok(tagged(self.variant, self.inner.finish()))
    }
}

/// Serializes a map's key as a PHP array key, which is an integer or a string.
struct KeySerializer;

fn key_error() -> Error {
    Error("a map key must be a string or an integer to be cached for PHP".to_owned())
}

impl ser::Serializer for KeySerializer {
    type Ok = Key;
    type Error = Error;
    type SerializeSeq = ser::Impossible<Key, Error>;
    type SerializeTuple = ser::Impossible<Key, Error>;
    type SerializeTupleStruct = ser::Impossible<Key, Error>;
    type SerializeTupleVariant = ser::Impossible<Key, Error>;
    type SerializeMap = ser::Impossible<Key, Error>;
    type SerializeStruct = ser::Impossible<Key, Error>;
    type SerializeStructVariant = ser::Impossible<Key, Error>;

    fn serialize_bool(self, value: bool) -> Result<Key> {
        Ok(Key::String(value.to_string().into_bytes()))
    }

    fn serialize_i8(self, value: i8) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_i16(self, value: i16) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_i32(self, value: i32) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_i64(self, value: i64) -> Result<Key> {
        Ok(Key::Int(value))
    }

    fn serialize_i128(self, value: i128) -> Result<Key> {
        Ok(array_key(value.to_string()))
    }

    fn serialize_u8(self, value: u8) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_u16(self, value: u16) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_u32(self, value: u32) -> Result<Key> {
        Ok(Key::Int(value.into()))
    }

    fn serialize_u64(self, value: u64) -> Result<Key> {
        Ok(array_key(value.to_string()))
    }

    fn serialize_u128(self, value: u128) -> Result<Key> {
        Ok(array_key(value.to_string()))
    }

    fn serialize_f32(self, _value: f32) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_f64(self, _value: f64) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_char(self, value: char) -> Result<Key> {
        Ok(array_key(value.to_string()))
    }

    fn serialize_str(self, value: &str) -> Result<Key> {
        Ok(array_key(value.to_owned()))
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<Key> {
        Ok(Key::String(value.to_vec()))
    }

    fn serialize_none(self) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Key> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_unit_variant(self, _name: &'static str, _index: u32, variant: &'static str) -> Result<Key> {
        Ok(array_key(variant.to_owned()))
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _name: &'static str, value: &T) -> Result<Key> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<Key> {
        Err(key_error())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq> {
        Err(key_error())
    }

    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple> {
        Err(key_error())
    }

    fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeTupleStruct> {
        Err(key_error())
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(key_error())
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap> {
        Err(key_error())
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct> {
        Err(key_error())
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(key_error())
    }
}

impl Key {
    fn into_string(self) -> String {
        match self {
            Self::Int(number) => number.to_string(),
            Self::String(bytes) => {
                String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
            }
        }
    }
}

/// Whether an array's keys are 0, 1, 2, and so on, in order, as PHP's `array_is_list()` checks.
fn is_list(entries: &[(Key, Value)]) -> bool {
    (0_i64..).zip(entries).all(|(index, (key, _))| *key == Key::Int(index))
}

/// The number that a numeric string stands for: an integer when it has no fraction or exponent and
/// fits, otherwise a float.
fn number(text: &str) -> Value {
    let text = text.trim_matches(is_php_whitespace);
    if let Some(integer) = integer(text.as_bytes()) {
        return integer;
    }

    Value::Float(text.parse().unwrap_or(f64::NAN))
}

fn string<'de, V: Visitor<'de>>(bytes: Vec<u8>, visitor: V) -> Result<V::Value> {
    match String::from_utf8(bytes) {
        Ok(text) => visitor.visit_string(text),
        Err(error) => visitor.visit_byte_buf(error.into_bytes()),
    }
}

impl<'de> de::Deserializer<'de> for Value {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Null => visitor.visit_unit(),
            Self::Bool(boolean) => visitor.visit_bool(boolean),
            Self::Int(number) => visitor.visit_i64(number),
            Self::Unsigned(number) => visitor.visit_u64(number),
            Self::Float(number) => visitor.visit_f64(number),
            Self::String(bytes) => string(bytes, visitor),
            Self::Array(entries) if is_list(&entries) => visit_seq(entries, visitor),
            Self::Array(entries) => visit_map(entries, visitor),
            Self::Numeric(text) => number(&text).deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Null => visitor.visit_none(),
            value => visitor.visit_some(value),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_string(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Numeric(text) => visitor.visit_string(text),
            value => value.deserialize_any(visitor),
        }
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_byte_buf(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::String(bytes) => visitor.visit_byte_buf(bytes),
            Self::Numeric(text) => visitor.visit_byte_buf(text.into_bytes()),
            value => value.deserialize_any(visitor),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Array(entries) if is_list(&entries) => visit_seq(entries, visitor),
            Self::Array(_) => Err(de::Error::invalid_type(de::Unexpected::Map, &visitor)),
            value => value.deserialize_any(visitor),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Array(entries) => visit_map(entries, visitor),
            value => value.deserialize_any(visitor),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self {
            Self::String(bytes) => visitor.visit_enum(Key::String(bytes).into_string().into_deserializer()),
            Self::Numeric(text) => visitor.visit_enum(text.into_deserializer()),
            Self::Array(mut entries) if entries.len() == 1 => {
                let (variant, value) = entries.remove(0);
                visitor.visit_enum(Variant {
                    name: variant.into_string(),
                    value,
                })
            }
            value => Err(de::Error::invalid_type(value.unexpected(), &"an enum variant")),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char unit unit_struct identifier
    }
}

impl Value {
    fn unexpected(&self) -> de::Unexpected<'_> {
        match self {
            Self::Null => de::Unexpected::Unit,
            Self::Bool(boolean) => de::Unexpected::Bool(*boolean),
            Self::Int(number) => de::Unexpected::Signed(*number),
            Self::Unsigned(number) => de::Unexpected::Unsigned(*number),
            Self::Float(number) => de::Unexpected::Float(*number),
            Self::String(bytes) => de::Unexpected::Bytes(bytes),
            Self::Array(_) => de::Unexpected::Map,
            Self::Numeric(text) => de::Unexpected::Str(text),
        }
    }
}

fn visit_seq<'de, V: Visitor<'de>>(entries: Vec<(Key, Value)>, visitor: V) -> Result<V::Value> {
    let len = entries.len();
    let mut items = Items(entries.into_iter());
    let value = visitor.visit_seq(&mut items)?;
    if items.0.len() > 0 {
        return Err(de::Error::invalid_length(len, &"fewer elements in the array"));
    }

    Ok(value)
}

fn visit_map<'de, V: Visitor<'de>>(entries: Vec<(Key, Value)>, visitor: V) -> Result<V::Value> {
    let len = entries.len();
    let mut entries = Entries {
        entries: entries.into_iter(),
        value: None,
    };
    let value = visitor.visit_map(&mut entries)?;
    if entries.entries.len() > 0 {
        return Err(de::Error::invalid_length(len, &"fewer elements in the array"));
    }

    Ok(value)
}

struct Items(std::vec::IntoIter<(Key, Value)>);

impl<'de> SeqAccess<'de> for Items {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        self.0.next().map(|(_, value)| seed.deserialize(value)).transpose()
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct Entries {
    entries: std::vec::IntoIter<(Key, Value)>,
    value: Option<Value>,
}

impl<'de> MapAccess<'de> for Entries {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        let Some((key, value)) = self.entries.next() else {
            return Ok(None);
        };
        self.value = Some(value);

        seed.deserialize(key).map(Some)
    }

    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value> {
        let value = self
            .value
            .take()
            .ok_or_else(|| Error("a map value was read before its key".to_owned()))?;

        seed.deserialize(value)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

/// Reads a PHP array key as a map key, which is a string, or an integer when the map wants one.
impl<'de> de::Deserializer<'de> for Key {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Int(number) => visitor.visit_string(number.to_string()),
            Self::String(bytes) => string(bytes, visitor),
        }
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self {
            Self::Int(number) => visitor.visit_i64(number),
            Self::String(bytes) => match integer(&bytes) {
                Some(number) => number.deserialize_any(visitor),
                None => string(bytes, visitor),
            },
        }
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_enum(self.into_string().into_deserializer())
    }

    serde::forward_to_deserialize_any! {
        bool i128 u128 f32 f64 char str string bytes byte_buf option unit unit_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

/// An enum variant with data, read from a one-entry array keyed by the variant's name.
struct Variant {
    name: String,
    value: Value,
}

impl<'de> de::EnumAccess<'de> for Variant {
    type Error = Error;
    type Variant = Value;

    fn variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<(T::Value, Value)> {
        let name = seed.deserialize(self.name.into_deserializer())?;

        Ok((name, self.value))
    }
}

impl<'de> VariantAccess<'de> for Value {
    type Error = Error;

    fn unit_variant(self) -> Result<()> {
        match self {
            Self::Null => Ok(()),
            value => Err(de::Error::invalid_type(value.unexpected(), &"a unit variant")),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value> {
        de::Deserializer::deserialize_seq(self, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(self, _fields: &'static [&'static str], visitor: V) -> Result<V::Value> {
        de::Deserializer::deserialize_map(self, visitor)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use serde::{Deserialize, Serialize};
    use serde_json::json;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Profile {
        name: String,
        roles: Vec<String>,
        active: bool,
        score: Option<f64>,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum Payment {
        Cash,
        Card { last4: String },
    }

    fn php(value: &impl Serialize) -> String {
        encode(value, false).unwrap()
    }

    #[test]
    fn scalars_are_written_as_php_writes_them() {
        assert_eq!(php(&()), "N;");
        assert_eq!(php(&None::<i64>), "N;");
        assert_eq!(php(&true), "b:1;");
        assert_eq!(php(&false), "b:0;");
        assert_eq!(php(&42), "i:42;");
        assert_eq!(php(&i64::MAX), "i:9223372036854775807;");
        assert_eq!(php(&i64::MIN), "i:-9223372036854775808;");
        assert_eq!(php(&""), "s:0:\"\";");
        assert_eq!(php(&"héllo \"q\" 🎉"), "s:15:\"héllo \"q\" 🎉\";");
        assert_eq!(php(&'é'), "s:2:\"é\";");
    }

    #[test]
    fn floats_are_formatted_as_php_formats_them() {
        let cases = [
            (1e15, "1000000000000000"),
            (1e16, "10000000000000000"),
            (1e17, "1.0E+17"),
            (1.5e17, "1.5E+17"),
            (123_456_789_012_345_680.0, "1.2345678901234568E+17"),
            (12_345_678_901_234_568.0, "12345678901234568"),
            (1e20, "1.0E+20"),
            (1e100, "1.0E+100"),
            (0.0001, "0.0001"),
            (0.001, "0.001"),
            (0.00001, "1.0E-5"),
            (1.5e-5, "1.5E-5"),
            (9.999e-5, "9.999E-5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (f64::MAX, "1.7976931348623157E+308"),
            (f64::MIN_POSITIVE, "2.2250738585072014E-308"),
            (5e-324, "5.0E-324"),
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (100.0, "100"),
            (-2.5, "-2.5"),
            (0.75, "0.75"),
            (f64::INFINITY, "INF"),
            (f64::NEG_INFINITY, "-INF"),
            (f64::NAN, "NAN"),
        ];

        for (number, formatted) in cases {
            assert_eq!(php(&number), format!("d:{formatted};"), "{number:e}");
            if number.is_finite() {
                assert_eq!(
                    decode::<f64>(&format!("d:{formatted};")).unwrap().to_bits(),
                    number.to_bits()
                );
            }
        }
        assert_eq!(php(&0.1_f32), "d:0.1;");
    }

    #[test]
    fn structs_maps_lists_and_enums_are_written_as_php_arrays() {
        let profile = Profile {
            name: "Taylor".into(),
            roles: vec!["admin".into(), "editor".into()],
            active: true,
            score: None,
        };
        assert_eq!(
            php(&profile),
            r#"a:4:{s:4:"name";s:6:"Taylor";s:5:"roles";a:2:{i:0;s:5:"admin";i:1;s:6:"editor";}s:6:"active";b:1;s:5:"score";N;}"#
        );
        assert_eq!(
            php(&json!({ "5": "a", "05": "b", "-1": "c", "-0": "d" })),
            r#"a:4:{i:5;s:1:"a";s:2:"05";s:1:"b";i:-1;s:1:"c";s:2:"-0";s:1:"d";}"#
        );
        assert_eq!(
            php(&BTreeMap::from([(3, "three"), (7, "seven")])),
            r#"a:2:{i:3;s:5:"three";i:7;s:5:"seven";}"#
        );
        assert_eq!(php(&Vec::<i64>::new()), "a:0:{}");
        assert_eq!(php(&(1.5, -0.0, 1e100)), "a:3:{i:0;d:1.5;i:1;d:-0;i:2;d:1.0E+100;}");
        assert_eq!(php(&Payment::Cash), r#"s:4:"Cash";"#);
        assert_eq!(
            php(&Payment::Card { last4: "4242".into() }),
            r#"a:1:{s:4:"Card";a:1:{s:5:"last4";s:4:"4242";}}"#
        );
        assert!(
            encode(&HashMap::from([(vec![1], 1)]), false).is_err(),
            "a key must be a string or integer"
        );
    }

    #[test]
    fn values_php_wrote_are_read_into_rust_types() {
        let profile: Profile = decode(
            r#"a:4:{s:4:"name";s:6:"Taylor";s:5:"roles";a:2:{i:0;s:5:"admin";i:1;s:6:"editor";}s:6:"active";b:1;s:5:"score";N;}"#,
        )
        .unwrap();
        assert_eq!(profile.roles, ["admin", "editor"]);
        assert_eq!(profile.score, None);

        let record = r#"a:5:{s:2:"id";i:42;s:4:"name";s:6:"Taylor";s:4:"tags";a:0:{}s:5:"ratio";d:0.75;s:6:"nested";a:2:{i:3;s:5:"three";i:7;s:5:"seven";}}"#;
        assert_eq!(
            decode::<serde_json::Value>(record).unwrap(),
            json!({ "id": 42, "name": "Taylor", "tags": [], "ratio": 0.75, "nested": { "3": "three", "7": "seven" } })
        );
        let nested: HashMap<i64, String> = decode(r#"a:2:{i:3;s:5:"three";i:7;s:5:"seven";}"#).unwrap();
        assert_eq!(nested[&7], "seven");
        assert_eq!(
            decode::<HashMap<String, i64>>("a:0:{}").unwrap(),
            HashMap::new(),
            "an empty array is an empty map"
        );
        assert_eq!(decode::<Vec<i64>>("a:0:{}").unwrap(), Vec::<i64>::new());
        assert!(
            decode::<Vec<String>>(r#"a:2:{i:3;s:5:"three";i:7;s:5:"seven";}"#).is_err(),
            "a map isn't a list"
        );

        assert_eq!(decode::<String>(r#"s:15:"héllo "q" 🎉";"#).unwrap(), "héllo \"q\" 🎉");
        assert_eq!(decode::<i64>("i:9223372036854775807;").unwrap(), i64::MAX);
        assert_eq!(decode::<u64>("i:18446744073709551615;").unwrap(), u64::MAX);
        assert_eq!(decode::<f64>("d:1.0E+100;").unwrap(), 1e100);
        assert_eq!(decode::<f64>("i:3;").unwrap(), 3.0);
        assert!(decode::<f64>("d:INF;").unwrap().is_infinite());
        assert!(decode::<i64>("d:1.5;").is_err());
        assert_eq!(decode::<Option<bool>>("N;").unwrap(), None);
        assert_eq!(decode::<Payment>(r#"s:4:"Cash";"#).unwrap(), Payment::Cash);
        assert_eq!(
            decode::<Payment>(r#"a:1:{s:4:"Card";a:1:{s:5:"last4";s:4:"4242";}}"#).unwrap(),
            Payment::Card { last4: "4242".into() }
        );
    }

    #[test]
    fn numbers_redis_keeps_as_digits_read_as_numbers_or_strings() {
        assert_eq!(encode(&42, true).unwrap(), "42");
        assert_eq!(encode(&-1.5, true).unwrap(), "-1.5");
        assert_eq!(encode(&1e20, true).unwrap(), "1.0E+20");
        assert_eq!(encode(&f64::INFINITY, true).unwrap(), "d:INF;");
        assert_eq!(encode(&"42", true).unwrap(), r#"s:2:"42";"#);
        assert_eq!(encode(&vec![1], true).unwrap(), "a:1:{i:0;i:1;}");

        assert_eq!(decode::<i64>("42").unwrap(), 42);
        assert_eq!(decode::<String>("42").unwrap(), "42");
        assert_eq!(decode::<f64>("1.0E+20").unwrap(), 1e20);
        assert_eq!(decode::<f64>(" 7").unwrap(), 7.0);
        assert_eq!(decode::<serde_json::Value>("-1.5").unwrap(), json!(-1.5));
        assert_eq!(decode::<u64>("18446744073709551615").unwrap(), u64::MAX);
    }

    #[test]
    fn numeric_strings_are_the_ones_php_accepts() {
        for numeric in [" 5", "5 ", "1e3", ".5", "5.", "+5", "-.5e-3", "\t5\n"] {
            assert!(is_numeric(numeric), "{numeric:?}");
        }
        for text in ["0x1A", " ", "", "1e", "5\0", ".", "-", "1e+", "INF", "NAN", "1_000"] {
            assert!(!is_numeric(text), "{text:?}");
        }
    }

    #[test]
    fn objects_enums_references_and_malformed_values_are_errors() {
        let object = decode::<serde_json::Value>(r#"O:8:"stdClass":0:{}"#).unwrap_err();
        assert!(object.to_string().contains("a PHP object"), "{object}");
        let enumeration = decode::<serde_json::Value>(r#"E:11:"Suit:Hearts";"#).unwrap_err();
        assert!(enumeration.to_string().contains("a PHP enum"), "{enumeration}");
        let reference = decode::<serde_json::Value>("a:2:{i:0;i:1;i:1;R:2;}").unwrap_err();
        assert!(reference.to_string().contains("a PHP reference"), "{reference}");

        for malformed in [
            "",
            "b:2;",
            "i:;",
            "i:5;junk",
            r#"s:5:"abc";"#,
            r#"s:2:"abc";"#,
            "a:2:{i:0;i:1;}",
            "a:1:{N;i:1;}",
            r#"{"json":true}"#,
        ] {
            assert!(decode::<serde_json::Value>(malformed).is_err(), "{malformed:?}");
        }
    }

    #[test]
    fn values_round_trip() {
        let profile = Profile {
            name: "Abigail".into(),
            roles: Vec::new(),
            active: false,
            score: Some(9.5),
        };
        assert_eq!(decode::<Profile>(&php(&profile)).unwrap(), profile);

        let counts = HashMap::from([("a".to_owned(), 1_u64), ("10".to_owned(), 2), ("05".to_owned(), 3)]);
        assert_eq!(decode::<HashMap<String, u64>>(&php(&counts)).unwrap(), counts);
        assert_eq!(decode::<u64>(&php(&u64::MAX)).unwrap(), u64::MAX);
        assert_eq!(
            decode::<Vec<Option<char>>>(&php(&vec![Some('x'), None])).unwrap(),
            [Some('x'), None]
        );
    }
}
