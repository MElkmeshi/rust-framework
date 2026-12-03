//! Attempts counted in fixed windows, as PHP Laravel's `RateLimiter` counts them.
//!
//! [`hit`] counts an attempt for a key and returns the attempts in the key's window. The first
//! attempt starts a window that lasts the decay you give, and the count resets when it ends.
//! [`too_many_attempts`], [`remaining`], and [`available_in`] read the window, and [`clear`]
//! forgets it. Each function matches the `RateLimiter` method of the same name, so code that
//! relies on Laravel's counts, such as a two-factor challenge that allows 5 codes a minute, keeps
//! working when you port it:
//!
//! ```no_run
//! use laravel::rate_limit::window;
//! use laravel::time::ToSpan;
//!
//! # async fn verify(user_id: u64) -> laravel::Result<()> {
//! let key = format!("two-factor:{user_id}");
//!
//! if window::too_many_attempts(&key, 5).await? {
//!     let seconds = window::available_in(&key).await?.as_secs();
//!     // Ask the user to wait...
//! }
//!
//! window::hit(&key, 60.seconds()).await?;
//! # Ok(()) }
//! ```
//!
//! Counts live in the default cache store under the keys Laravel uses: the key itself holds the
//! count, and `<key>:timer` holds the Unix time in seconds at which the window ends. Keys are
//! cleaned as Laravel cleans them, so `é` becomes `e`. An application that shares the cache
//! store and its prefix with a PHP Laravel application shares its counts too.
//!
//! Unlike [`attempt`](super::attempt), a key may use all of its attempts at the end of one window
//! and again at the start of the next.

#[doc(inline)]
pub use laravel_cache::rate_limit::window::{
    attempts, available_in, clear, hit, remaining, reset_attempts, too_many_attempts,
};
