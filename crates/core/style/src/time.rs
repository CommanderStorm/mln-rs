// The clocks of std::time. On wasm32-unknown-unknown (the browser
// build) std's `Instant::now()` and `SystemTime::now()` panic, as there is no
// OS clock; web-time reads `performance.now()` and `Date.now()` there and
// re-exports std::time everywhere else. Every crate reads the clocks through
// here.

use std::sync::LazyLock;

pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// Process-wide origin for signed-nanosecond timestamps shared between the
/// host clock (`clock_now_ns` / `Map::time_point_ns`) and plugin frame clocks
/// (`FrameInfo::time_point_ns` / `EvaluateCx::time_point_ns`).
static CLOCK_ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Converts `instant` to signed nanoseconds relative to the process-wide
/// monotonic origin. Instants earlier than the origin return negative values.
#[must_use]
pub fn instant_to_ns(instant: Instant) -> i64 {
    let origin = *CLOCK_ORIGIN;
    if let Some(after) = instant.checked_duration_since(origin) {
        i64::try_from(after.as_nanos()).unwrap_or(i64::MAX)
    } else if let Some(before) = origin.checked_duration_since(instant) {
        let nanos = i64::try_from(before.as_nanos()).unwrap_or(i64::MAX);
        nanos.saturating_neg()
    } else {
        0
    }
}

/// Returns the current monotonic clock timestamp in signed nanoseconds
/// relative to the same process-wide origin as [`instant_to_ns`].
#[must_use]
pub fn clock_now_ns() -> i64 {
    instant_to_ns(Instant::now())
}
