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
    /// For a thread that may wait: another start of a process can take long.
    pub fn wait() -> Self {
        while !acquire(Duration::from_secs(60)) {}
        Self(())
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
        let waiting = std::thread::spawn(|| {
            let got = acquire(Duration::from_secs(20));
            release();
            got
        });
        drop(turn);
        assert!(waiting.join().unwrap());
        drop(Turn::wait());
    }
}
