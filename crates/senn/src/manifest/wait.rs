//! How long to wait for something and how often to check.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::Result;

/// How long to wait for something and how often to check, in seconds.
#[derive(Debug, Clone, Deserialize)]
pub struct Wait {
    /// Seconds to wait before giving up.
    pub timeout: u64,

    /// Seconds between two checks.
    pub interval: u64,
}

impl Wait {
    /// The timeout as a duration.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout)
    }

    /// The interval as a duration.
    #[must_use]
    pub const fn interval(&self) -> Duration {
        Duration::from_secs(self.interval)
    }

    /// Runs `check` until it returns `true` or the timeout passes, with the interval between
    /// two checks. Returns `true` if the check passed and `false` after the timeout. The
    /// first check runs at once, and a check always runs before the timeout is read.
    ///
    /// # Errors
    ///
    /// The first error of `check`.
    pub async fn until(&self, mut check: impl AsyncFnMut() -> Result<bool>) -> Result<bool> {
        let start = Instant::now();

        loop {
            if check().await? {
                return Ok(true);
            }

            if start.elapsed() >= self.timeout() {
                return Ok(false);
            }

            tokio::time::sleep(self.interval()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn until_checks_until_the_check_passes_or_the_timeout_passes() {
        let checks = std::cell::Cell::new(0);
        let patient = Wait {
            timeout: 60,
            interval: 0,
        };
        let impatient = Wait {
            timeout: 0,
            interval: 0,
        };

        // The third check passes.
        let passed = patient
            .until(async || {
                checks.set(checks.get() + 1);
                Ok(checks.get() >= 3)
            })
            .await
            .unwrap();

        assert!(passed);
        assert_eq!(checks.get(), 3);

        let passed = impatient.until(async || Ok(false)).await.unwrap();

        assert!(!passed, "a timeout of zero still checks once, then gives up");
    }
}
