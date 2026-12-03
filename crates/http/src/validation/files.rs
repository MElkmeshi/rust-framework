use super::Field;
use super::decoded::Decoded;
use super::messages::Message;
use crate::http::UploadedFile;
use crate::http::input::InputValue;

/// The formats that the `image` rule accepts, detected by content. SVG isn't one, because an SVG
/// file can carry scripts.
const IMAGES: [&str; 5] = ["jpg", "png", "gif", "bmp", "webp"];

pub(super) fn file(field: &Field<'_>) -> Option<Message> {
    every(field, Message::rule("file"), |_| true)
}

pub(super) fn image(field: &Field<'_>) -> Option<Message> {
    every(field, Message::rule("image"), |file| {
        file.extension().is_some_and(|extension| IMAGES.contains(&extension))
    })
}

/// Checks that the file's content is one of `types`. Each type is an extension such as `pdf`, a
/// MIME type such as `application/pdf`, or a family of MIME types such as `video/*`.
pub(super) fn mimes(field: &Field<'_>, types: &[String]) -> Option<Message> {
    let failure = Message::rule("mimes").with("values", types.join(", "));
    every(field, failure, |file| {
        types.iter().any(|kind| {
            if !kind.contains('/') {
                return file
                    .extension()
                    .is_some_and(|detected| normalize(kind) == normalize(detected));
            }
            file.content_type()
                .is_some_and(|detected| match kind.strip_suffix("/*") {
                    Some(family) => detected
                        .split('/')
                        .next()
                        .is_some_and(|detected| detected.eq_ignore_ascii_case(family)),
                    None => kind.eq_ignore_ascii_case(detected),
                })
        })
    })
}

pub(super) fn extensions(field: &Field<'_>, extensions: &[String]) -> Option<Message> {
    let failure = Message::rule("extensions").with("values", extensions.join(", "));
    every(field, failure, |file| {
        file.client_extension().is_some_and(|client| {
            extensions
                .iter()
                .any(|extension| extension.eq_ignore_ascii_case(client))
        })
    })
}

pub(super) fn min_kilobytes(field: &Field<'_>, min: usize) -> Option<Message> {
    let failure = Message::rule("min_kilobytes").with("min", min.to_string());
    every(field, failure, |file| file.size() >= kilobytes(min))
}

pub(super) fn max_kilobytes(field: &Field<'_>, max: usize) -> Option<Message> {
    let failure = Message::rule("max_kilobytes").with("max", max.to_string());
    every(field, failure, |file| file.size() <= kilobytes(max))
}

fn decoded_file<'a>(item: &'a Decoded<'a>) -> Option<&'a UploadedFile> {
    match item {
        Decoded::File(file) => Some(file),
        Decoded::Raw(InputValue::File(file)) => Some(file),
        _ => None,
    }
}

/// Whether the field holds an uploaded file, or a non-empty list/map of uploaded files, and every
/// file passes.
fn every(field: &Field<'_>, failure: Message, valid: impl Fn(&UploadedFile) -> bool) -> Option<Message> {
    let passes = uploads(field).is_some_and(|files| files.into_iter().all(valid));

    (!passes).then_some(failure)
}

/// The field's uploaded file, or the files of its non-empty list/map, or `None` when the field
/// holds anything else.
fn uploads<'a>(field: &'a Field<'_>) -> Option<Vec<&'a UploadedFile>> {
    let files: Option<Vec<_>> = match field.decoded {
        Decoded::File(file) | Decoded::Raw(InputValue::File(file)) => Some(vec![file]),
        Decoded::List(items) => items.iter().map(decoded_file).collect(),
        Decoded::Set(set) => set.items.iter().map(decoded_file).collect(),
        Decoded::Map(map) => map.entries.iter().map(|(_, _, item)| decoded_file(item)).collect(),
        Decoded::Raw(InputValue::Array(items)) => items.iter().map(InputValue::as_file).collect(),
        Decoded::Raw(InputValue::Object(items)) => items.values().map(InputValue::as_file).collect(),
        _ => None,
    };

    files.filter(|files| !files.is_empty())
}

/// The size limits of the `dimensions` rule, which requires an uploaded JPEG, PNG, GIF, BMP, or
/// WebP image whose width and height in pixels meet each limit that's set.
///
/// ```
/// use laravel::validation::{Dimensions, Rule, Rules};
///
/// let banner = Dimensions::new().min_width(1200).max_height(600).ratio(2.0);
/// let rules = Rules::new().field("banner", [Rule::required(), Rule::dimensions(banner)]);
/// ```
///
/// A ratio is the width divided by the height, so `ratio(3.0 / 2.0)` asks for an image 1.5 times as
/// wide as it's tall. As in Laravel Classic, a ratio check allows a difference of
/// `1 / (max((width + height) / 2, height) + 1)`, so a 100 by 67 image passes `ratio(3.0 / 2.0)`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dimensions {
    width: Option<u32>,
    height: Option<u32>,
    min_width: Option<u32>,
    max_width: Option<u32>,
    min_height: Option<u32>,
    max_height: Option<u32>,
    ratio: Option<f64>,
    min_ratio: Option<f64>,
    max_ratio: Option<f64>,
}

impl Dimensions {
    /// No limits, so any image passes.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            ratio: None,
            min_ratio: None,
            max_ratio: None,
        }
    }

    /// Requires an image exactly this many pixels wide.
    #[must_use]
    pub const fn width(mut self, width: u32) -> Self {
        self.width = Some(width);
        self
    }

    /// Requires an image exactly this many pixels tall.
    #[must_use]
    pub const fn height(mut self, height: u32) -> Self {
        self.height = Some(height);
        self
    }

    /// Requires an image at least this many pixels wide.
    #[must_use]
    pub const fn min_width(mut self, min: u32) -> Self {
        self.min_width = Some(min);
        self
    }

    /// Allows an image at most this many pixels wide.
    #[must_use]
    pub const fn max_width(mut self, max: u32) -> Self {
        self.max_width = Some(max);
        self
    }

    /// Requires an image at least this many pixels tall.
    #[must_use]
    pub const fn min_height(mut self, min: u32) -> Self {
        self.min_height = Some(min);
        self
    }

    /// Allows an image at most this many pixels tall.
    #[must_use]
    pub const fn max_height(mut self, max: u32) -> Self {
        self.max_height = Some(max);
        self
    }

    /// Requires an image whose width divided by its height is this ratio, such as `3.0 / 2.0`.
    #[must_use]
    pub const fn ratio(mut self, ratio: f64) -> Self {
        self.ratio = Some(ratio);
        self
    }

    /// Requires an image whose width divided by its height is at least this ratio.
    #[must_use]
    pub const fn min_ratio(mut self, min: f64) -> Self {
        self.min_ratio = Some(min);
        self
    }

    /// Allows an image whose width divided by its height is at most this ratio.
    #[must_use]
    pub const fn max_ratio(mut self, max: f64) -> Self {
        self.max_ratio = Some(max);
        self
    }

    /// Requires an image whose width divided by its height is between these ratios.
    #[must_use]
    pub const fn ratio_between(self, min: f64, max: f64) -> Self {
        self.min_ratio(min).max_ratio(max)
    }

    fn allows(&self, width: u32, height: u32) -> bool {
        let exactly = |limit: Option<u32>, size: u32| limit.is_none_or(|limit| size == limit);
        let at_least = |limit: Option<u32>, size: u32| limit.is_none_or(|limit| size >= limit);
        let at_most = |limit: Option<u32>, size: u32| limit.is_none_or(|limit| size <= limit);
        let (width_f, height_f) = (f64::from(width), f64::from(height));
        let shown = width_f / height_f;
        let tolerance = 1.0 / (f64::midpoint(width_f, height_f).max(height_f) + 1.0);

        exactly(self.width, width)
            && at_least(self.min_width, width)
            && at_most(self.max_width, width)
            && exactly(self.height, height)
            && at_least(self.min_height, height)
            && at_most(self.max_height, height)
            && self.ratio.is_none_or(|ratio| (ratio - shown).abs() <= tolerance)
            && self.min_ratio.is_none_or(|min| min - shown <= tolerance)
            && self.max_ratio.is_none_or(|max| shown - max <= tolerance)
    }
}

/// Checks that every uploaded file is an image whose size meets the limits. Laravel Classic reads
/// the size of an SVG only when another rule allows SVG, and the `image` rule here never does.
pub(super) async fn dimensions(field: &Field<'_>, limits: &Dimensions) -> Option<Message> {
    let failure = Some(Message::rule("dimensions"));
    let Some(files) = uploads(field) else {
        return failure;
    };
    for file in files {
        let fits = file
            .dimensions()
            .await
            .is_some_and(|(width, height)| limits.allows(width, height));
        if !fits {
            return failure;
        }
    }
    None
}

fn kilobytes(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX).saturating_mul(1024)
}

fn normalize(extension: &str) -> String {
    let extension = extension.to_ascii_lowercase();
    if extension == "jpeg" {
        "jpg".to_owned()
    } else {
        extension
    }
}

#[cfg(test)]
mod tests {
    use super::Dimensions;

    #[test]
    fn ratios_allow_laravels_tolerance() {
        let three_by_two = Dimensions::new().ratio(3.0 / 2.0);
        assert!(three_by_two.allows(1500, 1000));
        assert!(three_by_two.allows(1000, 667));
        assert!(three_by_two.allows(100, 67));
        assert!(!three_by_two.allows(100, 66));
        assert!(!three_by_two.allows(1000, 670));

        let at_least = Dimensions::new().min_ratio(1.5);
        assert!(at_least.allows(1000, 667));
        assert!(!at_least.allows(1000, 680));
        let at_most = Dimensions::new().max_ratio(1.5);
        assert!(at_most.allows(1001, 667));
        assert!(!at_most.allows(1020, 667));
        assert!(Dimensions::new().ratio_between(1.0, 2.0).allows(3, 2));
    }

    #[test]
    fn sizes_are_inclusive_and_unset_limits_allow_any_size() {
        let limits = Dimensions::new()
            .min_width(10)
            .max_width(20)
            .min_height(5)
            .max_height(5);
        assert!(limits.allows(10, 5));
        assert!(limits.allows(20, 5));
        assert!(!limits.allows(9, 5));
        assert!(!limits.allows(21, 5));
        assert!(!limits.allows(15, 6));
        assert!(Dimensions::new().width(4).height(3).allows(4, 3));
        assert!(!Dimensions::new().width(4).allows(5, 3));
        assert!(Dimensions::new().allows(1, 100_000));
    }
}
