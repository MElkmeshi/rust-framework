//! JSON as PHP's `json_encode` prints it, for clients written against a PHP Laravel API.
//!
//! [`serde_json`] prints a whole float with a fraction, as `3500.0`, where PHP prints `3500`.
//! A client that reads the number as an integer can then fail to parse it. Set
//! `APP_PHP_JSON_NUMBERS=true` to print every float in [`Json`](crate::http::Json),
//! [`Created`](crate::http::Created), and [`JsonStream`](crate::http::JsonStream) responses
//! as PHP does, or serialize a single field with [`php_float`].
//!
//! To learn more, check out the
//! [responses](https://github.com/laravel/rust-framework/blob/0.x/docs/responses.md#numbers-in-json)
//! guide.

#[doc(inline)]
pub use laravel_core::json::{PhpFormatter, php_float};
