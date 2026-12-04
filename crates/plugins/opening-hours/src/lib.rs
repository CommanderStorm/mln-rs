//! OpenStreetMap `opening_hours` style expression plugin written solely on
//! [`mln_plugin`]:
//!
//! - [`IsOpenNowPlugin`] (`org.maplibre.is-open-now`): evaluates an OSM
//!   `opening_hours` string against a host-controlled [`OpeningHoursClock`]
//!   (`HOST` capability).
//!
//! Registers identically on an in-process `mln_engine::RegistryBuilder`
//! (`add_expression_plugin`) and on a C Plugin ABI host
//! (`mln_plugin_c::RegistryBuilder::register_expression`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::DateTime;
use mln_plugin::{
    ExprArg, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin,
};
use opening_hours::OpeningHours;
use parking_lot::Mutex;

/// Style expression name for [`IsOpenNowPlugin`].
pub const IS_OPEN_NOW_EXPRESSION: &str = "org.maplibre.is-open-now";

/// Maximum number of parsed OSM `opening_hours` schedules retained in memory.
const OPENING_HOURS_CACHE_LIMIT: usize = 256;

/// Small thread-safe bounded cache of parsed OSM `opening_hours` schedules.
#[derive(Clone, Default)]
struct OpeningHoursCache(Arc<Mutex<BTreeMap<String, Arc<OpeningHours>>>>);

impl OpeningHoursCache {
    fn get_or_parse(&self, schedule: &str) -> Result<Arc<OpeningHours>, String> {
        {
            let cache = self.0.lock();
            if let Some(oh) = cache.get(schedule) {
                return Ok(Arc::clone(oh));
            }
        }
        let parsed = Arc::new(
            schedule.parse::<OpeningHours>().map_err(|err| format!("invalid opening_hours '{schedule}': {err}"))?,
        );
        let mut cache = self.0.lock();
        if cache.len() >= OPENING_HOURS_CACHE_LIMIT && !cache.contains_key(schedule) {
            cache.clear();
        }
        cache.insert(schedule.to_owned(), Arc::clone(&parsed));
        Ok(parsed)
    }
}

/// Host-controlled wall clock read by [`IsOpenNowPlugin`].
///
/// Stores local wall-clock time as seconds since `1970-01-01T00:00:00` (matching
/// OSM `opening_hours` local-time semantics). An application updates this clock
/// on a cadence (for example, once per minute or as the user drags a time
/// scrubber) and then calls
/// `map.invalidate_expression_functions(Some(&[IS_OPEN_NOW_EXPRESSION]))`.
///
/// Because `OpeningHoursClock` wraps an in-process `Arc<AtomicI64>`, a single
/// update is visible across threads in a native process or a single-instance
/// Wasm build. When browser tile workers are enabled (each with its own Wasm
/// linear memory and plugin instance), the host must deliver the updated
/// timestamp to every worker and wait for each worker to apply and acknowledge
/// it before calling
/// `map.invalidate_expression_functions(Some(&[IS_OPEN_NOW_EXPRESSION]))`, so
/// relayout jobs sent over the tile-worker port cannot observe the old clock.
#[derive(Clone, Debug)]
pub struct OpeningHoursClock(Arc<AtomicI64>);

impl OpeningHoursClock {
    /// Creates a clock initialized to `local_unix_seconds`.
    #[must_use]
    pub fn new(local_unix_seconds: i64) -> Self {
        Self(Arc::new(AtomicI64::new(local_unix_seconds)))
    }

    /// Updates the local wall-clock timestamp read by [`IsOpenNowPlugin`].
    pub fn set_unix_seconds(&self, local_unix_seconds: i64) {
        self.0.store(local_unix_seconds, Ordering::Relaxed);
    }

    /// Returns the current local wall-clock timestamp in seconds since
    /// `1970-01-01T00:00:00`.
    #[must_use]
    pub fn unix_seconds(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// `["org.maplibre.is-open-now", ["get", "opening_hours"]] -> boolean` (`HOST` capability).
#[derive(Clone)]
pub struct IsOpenNowPlugin {
    clock: OpeningHoursClock,
    cache: OpeningHoursCache,
}

impl IsOpenNowPlugin {
    /// Creates a new plugin reading local wall-clock time from `clock`.
    #[must_use]
    pub fn new(clock: OpeningHoursClock) -> Self {
        Self { clock, cache: OpeningHoursCache::default() }
    }
}

impl std::fmt::Debug for IsOpenNowPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IsOpenNowPlugin").field("clock", &self.clock).finish_non_exhaustive()
    }
}

impl ExpressionPlugin for IsOpenNowPlugin {
    fn name(&self) -> &'static str {
        IS_OPEN_NOW_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::String]), ExprType::Boolean)
                .with_capabilities(ExprCapabilities::HOST),
        ]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> Result<ExprValue, String> {
        let [ExprArg::String(schedule)] = args else {
            return Err("org.maplibre.is-open-now expects (string)".into());
        };
        let seconds = self.clock.unix_seconds();
        let now = DateTime::from_timestamp(seconds, 0)
            .ok_or_else(|| format!("opening_hours timestamp out of range: {seconds}"))?
            .naive_utc();
        let parsed = self.cache.get_or_parse(schedule)?;
        Ok(ExprValue::Bool(parsed.is_open(now)))
    }
}
