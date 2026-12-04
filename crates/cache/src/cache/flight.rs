use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::error::Result;

type Landing = Option<Result<Arc<str>>>;

type Flights = HashMap<(u64, String), watch::Receiver<Landing>>;

static FLIGHTS: LazyLock<Mutex<Flights>> = LazyLock::new(Mutex::default);

/// The callback building the missing value of one key in one store. Callers in this process that
/// miss the key while it runs wait for its value instead of running their own callback.
pub(super) struct Flight {
    key: (u64, String),
    sender: watch::Sender<Landing>,
}

/// A caller waiting for another caller's [`Flight`].
pub(super) struct Waiter(watch::Receiver<Landing>);

pub(super) enum Joined {
    Leader(Flight),
    Waiter(Waiter),
}

/// Lead the flight building `key` in `store`, or wait for the one already in flight.
pub(super) fn join(store: u64, key: &str) -> Joined {
    match flights().entry((store, key.to_owned())) {
        Entry::Occupied(entry) => Joined::Waiter(Waiter(entry.get().clone())),
        Entry::Vacant(entry) => {
            let (sender, receiver) = watch::channel(None);
            let key = entry.key().clone();
            entry.insert(receiver);

            Joined::Leader(Flight { key, sender })
        }
    }
}

impl Flight {
    /// Give the waiters the encoded value, or the error, that the callback ended with.
    pub(super) fn land<T>(self, outcome: &Result<(T, Arc<str>)>) {
        let landing = outcome
            .as_ref()
            .map(|(_, encoded)| Arc::clone(encoded))
            .map_err(Clone::clone);
        self.sender.send_replace(Some(landing));
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        flights().remove(&self.key);
    }
}

impl Waiter {
    /// The encoded value or the error the flight landed, or `None` when its leader stopped first.
    pub(super) async fn landing(mut self) -> Landing {
        self.0.wait_for(Option::is_some).await.ok()?.clone()
    }
}

fn flights() -> MutexGuard<'static, Flights> {
    FLIGHTS.lock().unwrap_or_else(PoisonError::into_inner)
}
