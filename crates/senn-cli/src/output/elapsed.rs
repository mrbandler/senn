//! Durations in the output.

use std::fmt;
use std::time::Duration;

/// Seconds in a minute.
const MINUTE: u64 = 60;

/// Seconds in an hour.
const HOUR: u64 = 3600;

/// A duration as the output shows it: `4s`, `2m14s`, `1h03m`.
#[derive(Debug, Clone, Copy)]
pub struct Elapsed(pub Duration);

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.as_secs();
        match secs {
            0..MINUTE => write!(f, "{secs}s"),
            MINUTE..HOUR => write!(f, "{}m{:02}s", secs / MINUTE, secs % MINUTE),
            _ => write!(f, "{}h{:02}m", secs / HOUR, secs % HOUR / MINUTE),
        }
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn elapsed_is_short() {
        assert_eq!(Elapsed(Duration::from_millis(4200)).to_string(), "4s");
        assert_eq!(Elapsed(Duration::from_secs(134)).to_string(), "2m14s");
        assert_eq!(Elapsed(Duration::from_mins(63)).to_string(), "1h03m");
    }
}
