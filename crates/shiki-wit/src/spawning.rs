//! One process starts at a time.
//!
//! macOS has no call that makes a pipe and marks it as close-on-exec. A child
//! that another thread starts between the two steps inherits the pipe. A
//! helper lives long, so it would hold the pipe open for as long, and a reader
//! that waits for its end would hang. The C runtime starts processes of its
//! own, so both take this lock around their pipes and the start. A guard
//! cannot cross the C ABI, therefore this is not a plain `Mutex<()>`.
use std::{
    sync::{Condvar, Mutex, PoisonError},
    time::Duration,
};

static BUSY: Mutex<bool> = Mutex::new(false);
static FREED: Condvar = Condvar::new();

/// Whether the lock was free within `limit`. If so, [`release`] has to follow.
pub fn acquire(limit: Duration) -> bool {
    let busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut busy, _) = FREED
        .wait_timeout_while(busy, limit, |busy| *busy)
        .unwrap_or_else(PoisonError::into_inner);
    !std::mem::replace(&mut *busy, true)
}

pub fn release() {
    *BUSY.lock().unwrap_or_else(PoisonError::into_inner) = false;
    FREED.notify_one();
}

/// Holds the lock for one start from Rust.
pub struct Turn(());

impl Turn {
    /// Only for a thread that its caller leaves at the deadline, as the start
    /// of a helper has: another start of a process can take long.
    pub(super) fn wait() -> Self {
        while !acquire(Duration::from_secs(60)) {}
        Self(())
    }

    /// Does not wait. A caller with a deadline or a cancellation of its own
    /// asks again until then.
    pub fn try_now() -> Option<Self> {
        // Not `then_some`: dropping an unused guard would free the lock.
        acquire(Duration::ZERO).then(|| Self(()))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_has_one_owner_and_a_bounded_wait() {
        let turn = Turn::wait();
        // Another thread gives up, and leaves the lock with its owner.
        let other = || std::thread::spawn(|| acquire(Duration::from_millis(20)));
        assert!(!other().join().unwrap());
        assert!(!other().join().unwrap());
        assert!(Turn::try_now().is_none());
        // The failed attempt did not free it.
        assert!(Turn::try_now().is_none());
        let waiting = std::thread::spawn(|| {
            let got = acquire(Duration::from_secs(20));
            release();
            got
        });
        drop(turn);
        assert!(waiting.join().unwrap());
        // Tests at the same time start processes, but none keeps the lock.
        let limit = std::time::Instant::now() + Duration::from_secs(20);
        while Turn::try_now().is_none() {
            assert!(std::time::Instant::now() < limit);
        }
        drop(Turn::wait());
    }
}
