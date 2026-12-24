//! Counting how often something happens, to refuse it once it is too often.
//!
//! Counts live in memory. They start again when the process does and are not
//! shared between replicas.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Expired entries are cleared out once this many have piled up.
const SWEEP_AT: usize = 10_000;

/// Allows each key a number of uses per window of time.
pub struct Throttle<K> {
    limit: u32,
    window: Duration,
    counts: Mutex<Counts<K>>,
}

struct Counts<K> {
    by_key: HashMap<K, Count>,
    sweep_at: usize,
}

struct Count {
    started: Instant,
    used: u32,
}

impl<K: Eq + Hash> Throttle<K> {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit: limit.max(1),
            window,
            counts: Mutex::new(Counts {
                by_key: HashMap::new(),
                sweep_at: SWEEP_AT,
            }),
        }
    }

    pub fn window(&self) -> Duration {
        self.window
    }

    /// Counts one use of `key`. False once its allowance is spent.
    pub fn take(&self, key: K) -> bool {
        let now = Instant::now();
        let mut counts = self.lock();
        if counts.by_key.len() >= counts.sweep_at {
            counts
                .by_key
                .retain(|_, count| now.duration_since(count.started) < self.window);
            // Doubling keeps a flood of live keys from making every single
            // call walk all of them.
            counts.sweep_at = (counts.by_key.len() * 2).max(SWEEP_AT);
        }
        let count = counts.by_key.entry(key).or_insert(Count {
            started: now,
            used: 0,
        });
        if now.duration_since(count.started) >= self.window {
            *count = Count {
                started: now,
                used: 0,
            };
        }
        if count.used >= self.limit {
            return false;
        }
        count.used += 1;
        true
    }

    /// Takes back a use that turned out not to count.
    pub fn give_back(&self, key: &K) {
        if let Some(count) = self.lock().by_key.get_mut(key) {
            count.used = count.used.saturating_sub(1);
        }
    }

    /// Gives `key` its full allowance again.
    pub fn reset(&self, key: &K) {
        self.lock().by_key.remove(key);
    }

    /// A panic elsewhere cannot leave a count half-written, so a poisoned
    /// lock is still good to use.
    fn lock(&self) -> MutexGuard<'_, Counts<K>> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn each_key_has_its_own_allowance() {
        let throttle = Throttle::new(2, HOUR);
        assert!(throttle.take("a"));
        assert!(throttle.take("a"));
        assert!(!throttle.take("a"));
        assert!(throttle.take("b"));
    }

    #[test]
    fn uses_can_be_given_back_or_forgotten() {
        let throttle = Throttle::new(1, HOUR);
        assert!(throttle.take("a"));
        throttle.give_back(&"a");
        assert!(throttle.take("a"));
        assert!(!throttle.take("a"));
        throttle.reset(&"a");
        assert!(throttle.take("a"));
    }

    #[test]
    fn the_allowance_returns_when_the_window_passes() {
        let throttle = Throttle::new(1, Duration::from_millis(20));
        assert!(throttle.take("a"));
        assert!(!throttle.take("a"));
        std::thread::sleep(Duration::from_millis(30));
        assert!(throttle.take("a"));
    }

    #[test]
    fn expired_keys_do_not_pile_up() {
        let throttle = Throttle::new(1, Duration::from_millis(1));
        for key in 0..SWEEP_AT {
            throttle.take(key);
        }
        std::thread::sleep(Duration::from_millis(5));
        throttle.take(SWEEP_AT);
        assert_eq!(throttle.lock().by_key.len(), 1);
    }
}
