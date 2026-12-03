//! The implementation of `laravel::rate_limit::window`. The `laravel-rust` package documents this module.

use std::time::{Duration, UNIX_EPOCH};

use jiff::ZonedDateTimeArithmetic;

use crate::Result;
use crate::cache::{self, Repository};
use crate::time::ExactDuration;

/// Count an attempt for the key, and return the number of attempts in its window. The first
/// attempt starts a window that lasts `decay`, such as `60.seconds()`, as Laravel's
/// `RateLimiter::hit` does.
///
/// # Errors
///
/// Fails when the cache store can't be written, or when the key's count isn't an integer.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn hit(key: &str, decay: impl Into<ZonedDateTimeArithmetic>) -> Result<u64> {
    let key = clean_key(key);
    let decay = whole_seconds(crate::clock::exact_duration(decay));
    let store = store()?;

    store
        .add(&timer_key(&key), unix_seconds().saturating_add(decay.as_secs()), decay)
        .await?;
    let hits = store.increment_or_add(&key, 1, decay).await?;

    Ok(u64::try_from(hits).unwrap_or_default())
}

/// The number of attempts in the key's window.
///
/// # Errors
///
/// Fails when the cache store can't be read, or when the key's count isn't an integer.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn attempts(key: &str) -> Result<u64> {
    count(&store()?, &clean_key(key)).await
}

/// Whether the key has used `max` attempts in a window that hasn't ended. A count whose window
/// has ended is forgotten, as Laravel's `RateLimiter::tooManyAttempts` does.
///
/// # Errors
///
/// Fails when the cache store can't be read or written, or when the key's count isn't an integer.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn too_many_attempts(key: &str, max: u32) -> Result<bool> {
    let key = clean_key(key);
    let store = store()?;

    if count(&store, &key).await? < u64::from(max) {
        return Ok(false);
    }
    if store.has(&timer_key(&key)).await? {
        return Ok(true);
    }
    store.forget(&key).await?;

    Ok(false)
}

/// The number of attempts the key has left of `max` in its window.
///
/// # Errors
///
/// Fails when the cache store can't be read, or when the key's count isn't an integer.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn remaining(key: &str, max: u32) -> Result<u32> {
    let attempts = attempts(key).await?;

    Ok(u32::try_from(u64::from(max).saturating_sub(attempts)).unwrap_or_default())
}

/// How long until the key's window ends, in whole seconds, or zero when it has none.
///
/// # Errors
///
/// Fails when the cache store can't be read, or when the window's end isn't an integer.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn available_in(key: &str) -> Result<ExactDuration> {
    let available_at = store()?.get::<u64>(&timer_key(&clean_key(key))).await?;
    let seconds = available_at.unwrap_or_default().saturating_sub(unix_seconds());

    Ok(Duration::from_secs(seconds).into())
}

/// Forget the key's attempts, and say whether it had any, but keep its window.
///
/// # Errors
///
/// Fails when the cache store can't be written.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn reset_attempts(key: &str) -> Result<bool> {
    store()?.forget(&clean_key(key)).await
}

/// Forget the key's attempts and its window, such as after a successful login.
///
/// # Errors
///
/// Fails when the cache store can't be written.
///
/// # Panics
///
/// Panics outside an application context.
pub async fn clear(key: &str) -> Result<()> {
    let key = clean_key(key);
    let store = store()?;

    store.forget(&key).await?;
    store.forget(&timer_key(&key)).await?;

    Ok(())
}

fn store() -> Result<Repository> {
    cache::manager().default_store()
}

async fn count(store: &Repository, key: &str) -> Result<u64> {
    let count = store.get::<i64>(key).await?.unwrap_or_default();

    Ok(u64::try_from(count).unwrap_or_default())
}

fn timer_key(key: &str) -> String {
    format!("{key}:timer")
}

fn unix_seconds() -> u64 {
    crate::clock::system_now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// A decay in the whole seconds Laravel counts in, rounded up, and at least one.
fn whole_seconds(decay: Duration) -> Duration {
    let seconds = decay.as_secs() + u64::from(decay.subsec_nanos() > 0);

    Duration::from_secs(seconds.max(1))
}

/// The key as Laravel's `RateLimiter::cleanRateLimiterKey` writes it: each character that
/// `htmlentities` turns into a named entity of letters becomes the entity's first letter, and
/// each other entity stays, such as `&#039;` for an apostrophe.
fn clean_key(key: &str) -> String {
    key.chars()
        .fold(String::with_capacity(key.len()), |mut cleaned, character| {
            match entity_letter(character) {
                Some(replacement) => cleaned.push_str(replacement),
                None => cleaned.push(character),
            }
            cleaned
        })
}

/// What a character that `htmlentities` encodes becomes in a clean key, from PHP's HTML 4.01
/// entity table.
fn entity_letter(character: char) -> Option<&'static str> {
    Some(match character {
        '\'' => "&#039;",
        '½' => "&frac12;",
        '¼' => "&frac14;",
        '¾' => "&frac34;",
        '¹' => "&sup1;",
        '²' => "&sup2;",
        '³' => "&sup3;",
        '∴' => "&there4;",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Æ' | 'Α' => "A",
        'Β' => "B",
        'Ç' | 'Χ' => "C",
        'Δ' | '‡' => "D",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ð' | 'Ε' | 'Η' => "E",
        'Γ' => "G",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ι' => "I",
        'Κ' => "K",
        'Λ' => "L",
        'Μ' => "M",
        'Ñ' | 'Ν' => "N",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Œ' | 'Ο' | 'Ω' => "O",
        'Π' | 'Φ' | 'Ψ' | '″' => "P",
        'Ρ' => "R",
        'Š' | 'Σ' => "S",
        'Þ' | 'Θ' | 'Τ' => "T",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Υ' => "U",
        'Ξ' => "X",
        'Ý' | 'Ÿ' => "Y",
        'Ζ' => "Z",
        '&' | '´' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'æ' | 'α' | 'ℵ' | '∠' | '∧' | '≈' => "a",
        '¦' | 'β' | '„' | '•' => "b",
        '¢' | '¤' | '©' | '¸' | 'ç' | 'ˆ' | 'χ' | '↵' | '∩' | '∪' | '≅' | '♣' => "c",
        '°' | '÷' | 'δ' | '†' | '↓' | '⇓' | '♦' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ð' | 'ε' | 'η' | '\u{2002}' | '\u{2003}' | '€' | '∃' | '∅' | '≡' => "e",
        'ƒ' | '⁄' | '∀' => "f",
        '>' | 'γ' | '≥' => "g",
        '…' | '↔' | '⇔' | '♥' => "h",
        '¡' | '¿' | 'ì' | 'í' | 'î' | 'ï' | 'ι' | 'ℑ' | '∈' | '∞' | '∫' => "i",
        'κ' => "k",
        '<' | '«' | 'λ' | '\u{200e}' | '‘' | '“' | '‹' | '←' | '⇐' | '∗' | '≤' | '⌈' | '⌊' | '〈' | '◊' => {
            "l"
        }
        '¯' | 'µ' | '·' | 'μ' | '—' | '−' => "m",
        '\u{a0}' | '¬' | 'ñ' | 'ν' | '–' | '∇' | '∉' | '∋' | '≠' | '⊄' => "n",
        'ª' | 'º' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'œ' | 'ο' | 'ω' | '‾' | '∨' | '⊕' | '⊗' => {
            "o"
        }
        '£' | '±' | '¶' | 'π' | 'φ' | 'ψ' | 'ϖ' | '‰' | '′' | '∂' | '∏' | '∝' | '⊥' => "p",
        '"' => "q",
        '®' | '»' | 'ρ' | '\u{200f}' | '’' | '”' | '›' | 'ℜ' | '→' | '⇒' | '√' | '⌉' | '⌋' | '〉' => {
            "r"
        }
        '§' | '\u{ad}' | 'ß' | 'š' | 'ς' | 'σ' | '‚' | '∑' | '∼' | '⊂' | '⊃' | '⊆' | '⊇' | '⋅' | '♠' => {
            "s"
        }
        '×' | 'þ' | '˜' | 'θ' | 'τ' | 'ϑ' | '\u{2009}' | '™' => "t",
        '¨' | 'ù' | 'ú' | 'û' | 'ü' | 'υ' | 'ϒ' | '↑' | '⇑' => "u",
        '℘' => "w",
        'ξ' => "x",
        '¥' | 'ý' | 'ÿ' => "y",
        'ζ' | '\u{200c}' | '\u{200d}' => "z",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_cleaned_as_php_laravel_cleans_them() {
        assert_eq!(
            clean_key("login:taylor@example.com|127.0.0.1"),
            "login:taylor@example.com|127.0.0.1"
        );
        assert_eq!(clean_key("login:Zoë&Co<'é'>"), "login:ZoeaCol&#039;e&#039;g");
        assert_eq!(clean_key("\"½ €²\u{a0}"), "q&frac12; e&sup2;n");
        assert_eq!(clean_key("ءΩ∴"), "ءO&there4;");
    }

    #[test]
    fn decays_are_whole_seconds() {
        assert_eq!(whole_seconds(Duration::from_secs(60)), Duration::from_secs(60));
        assert_eq!(whole_seconds(Duration::from_millis(1_500)), Duration::from_secs(2));
        assert_eq!(whole_seconds(Duration::ZERO), Duration::from_secs(1));
    }
}
