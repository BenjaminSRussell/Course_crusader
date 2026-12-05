//! AutoThrottle: adaptive per-domain request delay derived from observed latency
//! (port of Scrapy's `scrapy.extensions.throttle.AutoThrottle`, with the project's settings:
//! start delay 1 s, max delay 10 s, target concurrency 2.0).

pub const AUTOTHROTTLE_START_DELAY: f64 = 1.0;
pub const AUTOTHROTTLE_MAX_DELAY: f64 = 10.0;
pub const AUTOTHROTTLE_TARGET_CONCURRENCY: f64 = 2.0;

#[derive(Debug, Clone)]
pub struct AutoThrottle {
    target_concurrency: f64,
    mindelay: f64,
    maxdelay: f64,
    /// Current delay between requests to the domain, in seconds.
    pub delay: f64,
}

impl AutoThrottle {
    /// `mindelay` is the configured DOWNLOAD_DELAY (the floor the delay never drops below).
    pub fn new(mindelay: f64) -> Self {
        Self::with(
            mindelay,
            AUTOTHROTTLE_MAX_DELAY,
            AUTOTHROTTLE_START_DELAY,
            AUTOTHROTTLE_TARGET_CONCURRENCY,
        )
    }

    pub fn with(mindelay: f64, maxdelay: f64, start_delay: f64, target_concurrency: f64) -> Self {
        AutoThrottle {
            target_concurrency,
            mindelay,
            maxdelay,
            delay: mindelay.max(start_delay),
        }
    }

    /// Adjust the delay after a response that took `latency` seconds (request sent -> headers
    /// received) with HTTP `status` (`_adjust_delay`).
    pub fn on_response(&mut self, latency: f64, status: u16) {
        // A server needing `latency` s to respond should be sent a request every latency/N s to
        // keep N requests in flight.
        let target_delay = latency / self.target_concurrency;
        // Move towards the target, but never below it when it is larger than the old delay.
        let mut new_delay = (self.delay + target_delay) / 2.0;
        new_delay = new_delay.max(target_delay);
        new_delay = new_delay.max(self.mindelay).min(self.maxdelay);
        // Error pages are small and fast; do not let them shrink the delay.
        if status != 200 && new_delay <= self.delay {
            return;
        }
        self.delay = new_delay;
    }

    /// Scrapy's RANDOMIZE_DOWNLOAD_DELAY: uniform in [0.5, 1.5] x delay (`unit` in [0, 1)).
    pub fn randomized(&self, unit: f64) -> f64 {
        (0.5 + unit) * self.delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_max_of_min_and_start_delay() {
        assert_eq!(AutoThrottle::new(0.5).delay, 1.0);
        assert_eq!(AutoThrottle::new(1.5).delay, 1.5);
    }

    #[test]
    fn slow_server_raises_delay_fast_server_lowers_it_to_floor() {
        let mut t = AutoThrottle::new(1.0);
        t.on_response(6.0, 200); // target 3.0 > old 1.0 -> jump to target
        assert_eq!(t.delay, 3.0);
        t.on_response(0.2, 200); // target 0.1 -> mean 1.55
        assert!((t.delay - 1.55).abs() < 1e-12);
        for _ in 0..50 {
            t.on_response(0.0, 200);
        }
        assert!(
            (t.delay - 1.0).abs() < 1e-9,
            "never below DOWNLOAD_DELAY, got {}",
            t.delay
        );
    }

    #[test]
    fn delay_is_capped_at_max() {
        let mut t = AutoThrottle::new(1.0);
        t.on_response(100.0, 200);
        assert_eq!(t.delay, AUTOTHROTTLE_MAX_DELAY);
    }

    #[test]
    fn error_responses_cannot_shrink_the_delay() {
        let mut t = AutoThrottle::new(1.0);
        t.on_response(6.0, 200);
        assert_eq!(t.delay, 3.0);
        t.on_response(0.1, 404);
        assert_eq!(t.delay, 3.0, "fast 404 must not reduce the delay");
        t.on_response(20.0, 503);
        assert_eq!(t.delay, 10.0, "slow error responses may still increase it");
    }

    #[test]
    fn randomisation_bounds() {
        let t = AutoThrottle::new(2.0);
        assert_eq!(t.randomized(0.0), 1.0);
        assert_eq!(t.randomized(0.5), 2.0);
        assert!(t.randomized(0.999) < 3.0);
    }
}
