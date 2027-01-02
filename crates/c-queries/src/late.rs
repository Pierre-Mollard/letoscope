//! A limit of time for a search: one strange file must not keep all the cores busy.
//!
//! The code that can take long asks [`is_late`], and then stops. What it found until there can be wrong, and is not used.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    static END: Cell<Option<Instant>> = const { Cell::new(None) };
    /// How many times nobody has looked at the clock.
    static ASKED: Cell<u32> = const { Cell::new(0) };
    static IS_LATE: Cell<bool> = const { Cell::new(false) };
}

/// Looking at the clock each time would take longer than the work.
const EACH: u32 = 64;

/// Whether the search of this thread has to stop.
pub fn is_late() -> bool {
    if IS_LATE.get() {
        return true;
    }
    let asked = ASKED.get().wrapping_add(1);
    ASKED.set(asked);
    if !asked.is_multiple_of(EACH) {
        return false;
    }
    let is_late = END.get().is_some_and(|end| Instant::now() >= end);
    IS_LATE.set(is_late);
    is_late
}

/// `None` when the work takes longer than the limit. Without any, it goes to its end.
pub fn within<T>(limit: Option<Duration>, work: impl FnOnce() -> T) -> Option<T> {
    END.set(limit.and_then(|limit| Instant::now().checked_add(limit)));
    IS_LATE.set(false);
    let found = work();
    END.set(None);
    (!IS_LATE.replace(false)).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops() {
        let count = |limit| {
            within(limit, || {
                let mut count = 0u64;
                while count < 1_000_000 && !is_late() {
                    count += 1;
                }
                count
            })
        };
        assert_eq!(count(Some(Duration::ZERO)), None);
        // The one before changes nothing.
        assert_eq!(count(Some(Duration::from_secs(60))), Some(1_000_000));
        assert_eq!(count(Some(Duration::MAX)), Some(1_000_000));
        assert_eq!(count(None), Some(1_000_000));
        assert!(!(0..1000).any(|_| is_late()));
    }
}
