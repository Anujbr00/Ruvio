//! Clock abstraction (Phase 2 §1.5).
//!
//! Logic that writes `updated_at` timestamps, expiry checks, cooldowns
//! and cache TTLs reads time through [`Clock`] instead of calling
//! `SystemTime::now`/`Instant::now` directly, so tests can substitute
//! [`ManualClock`] and make time deterministic offline. Async
//! sleeps/timeouts stay on `tokio::time` — this trait is for
//! wall/monotonic *reads* in logic, not scheduling.
//!
//! Injection follows the config pattern (§1.4): construct once at the
//! composition root (`SystemClock` in production) and pass
//! `Arc<dyn Clock>` down. Crate-by-crate migration of the ~36 direct
//! `now` call sites proceeds with each crate's existing tests as the
//! safety net; `discover_servers` latency measurement (moving to
//! [`crate::discover_servers_with_clock`]) is the first wired consumer.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Time reads for logic. Object-safe (`Send + Sync` supertraits).
pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch (wall clock).
    fn now_epoch_ms(&self) -> i64;
    /// Monotonic milliseconds (arbitrary origin, never goes backwards
    /// within a process): durations, TTLs, latency.
    fn monotonic_ms(&self) -> u64;
}

/// Production clock: `SystemTime` wall clock + a process-wide
/// `Instant` base for monotonic reads.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

fn monotonic_base() -> Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    *BASE.get_or_init(Instant::now)
}

impl Clock for SystemClock {
    fn now_epoch_ms(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_millis() as i64,
            Err(e) => -(e.duration().as_millis() as i64),
        }
    }

    fn monotonic_ms(&self) -> u64 {
        monotonic_base().elapsed().as_millis() as u64
    }
}

/// Deterministic test clock: settable/advanceable atomics.
/// `advance_ms` moves both clocks forward by the same delta.
#[derive(Debug)]
pub struct ManualClock {
    epoch_ms: AtomicI64,
    monotonic_ms: AtomicU64,
}

impl ManualClock {
    pub fn new(epoch_ms: i64, monotonic_ms: u64) -> Self {
        Self {
            epoch_ms: AtomicI64::new(epoch_ms),
            monotonic_ms: AtomicU64::new(monotonic_ms),
        }
    }

    /// Clock frozen at the given epoch time; monotonic starts at the
    /// same value (clamped at 0) so relative math reads naturally.
    pub fn at_epoch_ms(epoch_ms: i64) -> Self {
        Self::new(epoch_ms, epoch_ms.max(0) as u64)
    }

    pub fn set_epoch_ms(&self, epoch_ms: i64) {
        self.epoch_ms.store(epoch_ms, Ordering::SeqCst);
    }

    pub fn set_monotonic_ms(&self, monotonic_ms: u64) {
        self.monotonic_ms.store(monotonic_ms, Ordering::SeqCst);
    }

    /// Move both clocks forward by `delta_ms` (epoch may move
    /// backwards with a negative delta; monotonic saturates at 0).
    pub fn advance_ms(&self, delta_ms: i64) {
        self.epoch_ms.fetch_add(delta_ms, Ordering::SeqCst);
        if delta_ms >= 0 {
            self.monotonic_ms
                .fetch_add(delta_ms as u64, Ordering::SeqCst);
        } else {
            let back = (-delta_ms) as u64;
            let cur = self.monotonic_ms.load(Ordering::SeqCst);
            self.monotonic_ms
                .store(cur.saturating_sub(back), Ordering::SeqCst);
        }
    }
}

impl Clock for ManualClock {
    fn now_epoch_ms(&self) -> i64 {
        self.epoch_ms.load(Ordering::SeqCst)
    }

    fn monotonic_ms(&self) -> u64 {
        self.monotonic_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_reports_real_epoch_and_monotonic() {
        let clock = SystemClock;
        let epoch = clock.now_epoch_ms();
        // After 2020-01-01 in epoch ms, with sane upper sanity bound.
        assert!(epoch > 1_577_836_800_000, "epoch={epoch}");
        assert!(epoch < 4_102_444_800_000, "epoch={epoch}");
        let a = clock.monotonic_ms();
        let b = clock.monotonic_ms();
        assert!(b >= a, "monotonic must not go backwards: {a} -> {b}");
    }

    #[test]
    fn manual_clock_set_and_advance() {
        let clock = ManualClock::at_epoch_ms(1_700_000_000_000);
        assert_eq!(clock.now_epoch_ms(), 1_700_000_000_000);
        assert_eq!(clock.monotonic_ms(), 1_700_000_000_000);

        clock.advance_ms(1_500);
        assert_eq!(clock.now_epoch_ms(), 1_700_000_001_500);
        assert_eq!(clock.monotonic_ms(), 1_700_000_001_500);

        clock.set_epoch_ms(42);
        clock.set_monotonic_ms(7);
        assert_eq!(clock.now_epoch_ms(), 42);
        assert_eq!(clock.monotonic_ms(), 7);

        // Negative advance: epoch follows, monotonic saturates at 0.
        clock.advance_ms(-10);
        assert_eq!(clock.now_epoch_ms(), 32);
        assert_eq!(clock.monotonic_ms(), 0);
    }

    #[test]
    fn manual_clock_is_usable_through_dyn() {
        let clock: std::sync::Arc<dyn Clock> =
            std::sync::Arc::new(ManualClock::new(100, 5));
        assert_eq!(clock.now_epoch_ms(), 100);
        assert_eq!(clock.monotonic_ms(), 5);
    }
}
