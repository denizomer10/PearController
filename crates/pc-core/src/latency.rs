//! Lock-free latency statistics (input report arrival → virtual report sent).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Bucket width in microseconds and bucket count (covers 0..10 ms; the last
/// bucket collects everything slower).
const BUCKET_US: u64 = 10;
const BUCKETS: usize = 1001;

pub struct LatencyStats {
    buckets: Box<[AtomicU64]>,
    count: AtomicU64,
    sum_us: AtomicU64,
    max_us: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LatencySummary {
    pub count: u64,
    pub mean_us: f64,
    pub p50_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

impl Default for LatencyStats {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyStats {
    pub fn new() -> Self {
        Self {
            buckets: (0..BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            count: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn record(&self, us: u64) {
        let b = ((us / BUCKET_US) as usize).min(BUCKETS - 1);
        self.buckets[b].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(us, Ordering::Relaxed);
        self.max_us.fetch_max(us, Ordering::Relaxed);
    }

    pub fn summary(&self) -> LatencySummary {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return LatencySummary::default();
        }
        let percentile = |q: f64| -> u64 {
            let target = ((count as f64) * q).ceil().max(1.0) as u64;
            let mut seen = 0;
            for (i, b) in self.buckets.iter().enumerate() {
                seen += b.load(Ordering::Relaxed);
                if seen >= target {
                    return (i as u64 + 1) * BUCKET_US;
                }
            }
            BUCKETS as u64 * BUCKET_US
        };
        LatencySummary {
            count,
            mean_us: self.sum_us.load(Ordering::Relaxed) as f64 / count as f64,
            p50_us: percentile(0.50),
            p99_us: percentile(0.99),
            max_us: self.max_us.load(Ordering::Relaxed),
        }
    }

    pub fn reset(&self) {
        for b in self.buckets.iter() {
            b.store(0, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Relaxed);
        self.sum_us.store(0, Ordering::Relaxed);
        self.max_us.store(0, Ordering::Relaxed);
    }
}

/// Report-rate meter (reports per second over a sliding one-second window).
pub struct RateMeter {
    window_start: Instant,
    in_window: u32,
    last_rate: u32,
}

impl Default for RateMeter {
    fn default() -> Self {
        Self { window_start: Instant::now(), in_window: 0, last_rate: 0 }
    }
}

impl RateMeter {
    /// Count one report; returns the latest completed per-second rate.
    #[inline]
    pub fn tick(&mut self) -> u32 {
        self.in_window += 1;
        let elapsed = self.window_start.elapsed();
        if elapsed.as_millis() >= 1000 {
            self.last_rate = (self.in_window as f64 / elapsed.as_secs_f64()).round() as u32;
            self.in_window = 0;
            self.window_start = Instant::now();
        }
        self.last_rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_percentiles() {
        let s = LatencyStats::new();
        for us in 1..=100 {
            s.record(us);
        }
        s.record(5000);
        let sum = s.summary();
        assert_eq!(sum.count, 101);
        assert_eq!(sum.max_us, 5000);
        assert!(sum.p50_us <= 60 && sum.p50_us >= 50, "{:?}", sum);
        assert!(sum.p99_us >= 100, "{:?}", sum);
    }
}
