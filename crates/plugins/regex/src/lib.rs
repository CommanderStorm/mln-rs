//! Regular expression style expression plugins written solely on
//! [`mln_plugin`]:
//!
//! - [`RegexMatchPlugin`] (`org.maplibre.regex-match`): tests whether a regular
//!   expression matches anywhere in a string.
//! - [`RegexReplacePlugin`] (`org.maplibre.regex-replace`): replaces all regex
//!   matches in a string (supporting `$1` capture groups).
//!
//! Both plugins register identically on an in-process
//! `mln_engine::RegistryBuilder` (`add_expression_plugin`) and on a C Plugin
//! ABI host (`mln_plugin_c::RegistryBuilder::register_expression`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use std::collections::BTreeMap;
use std::sync::Arc;

use mln_plugin::{ExprArg, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin};
use parking_lot::Mutex;
use regex::Regex;

/// Style expression name for [`RegexMatchPlugin`].
pub const REGEX_MATCH_EXPRESSION: &str = "org.maplibre.regex-match";

/// Style expression name for [`RegexReplacePlugin`].
pub const REGEX_REPLACE_EXPRESSION: &str = "org.maplibre.regex-replace";

/// Maximum number of compiled regular expressions retained in a [`RegexCache`].
const REGEX_CACHE_LIMIT: usize = 64;

/// Thread-safe bounded cache of compiled regular expressions that can be shared
/// between [`RegexMatchPlugin`] and [`RegexReplacePlugin`].
#[derive(Clone, Debug, Default)]
pub struct RegexCache(Arc<Mutex<BTreeMap<String, Arc<Regex>>>>);

impl RegexCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn get_or_compile(&self, pattern: &str) -> Result<Arc<Regex>, String> {
        {
            let cache = self.0.lock();
            if let Some(re) = cache.get(pattern) {
                return Ok(Arc::clone(re));
            }
        }
        let compiled = Arc::new(Regex::new(pattern).map_err(|err| format!("invalid regex '{pattern}': {err}"))?);
        let mut cache = self.0.lock();
        if cache.len() >= REGEX_CACHE_LIMIT && !cache.contains_key(pattern) {
            cache.clear();
        }
        cache.insert(pattern.to_owned(), Arc::clone(&compiled));
        Ok(compiled)
    }
}

/// `["org.maplibre.regex-match", text, pattern] -> boolean`.
#[derive(Clone, Debug, Default)]
pub struct RegexMatchPlugin {
    cache: RegexCache,
}

impl RegexMatchPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_cache(cache: RegexCache) -> Self {
        Self { cache }
    }
}

impl ExpressionPlugin for RegexMatchPlugin {
    fn name(&self) -> &'static str {
        REGEX_MATCH_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::String, ExprType::String]), ExprType::Boolean)]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> Result<ExprValue, String> {
        let [ExprArg::String(text), ExprArg::String(pattern)] = args else {
            return Err("org.maplibre.regex-match expects (string, string)".into());
        };
        let re = self.cache.get_or_compile(pattern)?;
        Ok(ExprValue::Bool(re.is_match(text)))
    }
}

/// `["org.maplibre.regex-replace", text, pattern, replacement] -> string`.
#[derive(Clone, Debug, Default)]
pub struct RegexReplacePlugin {
    cache: RegexCache,
}

impl RegexReplacePlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_cache(cache: RegexCache) -> Self {
        Self { cache }
    }
}

impl ExpressionPlugin for RegexReplacePlugin {
    fn name(&self) -> &'static str {
        REGEX_REPLACE_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(
            ExprParams::Fixed(vec![ExprType::String, ExprType::String, ExprType::String]),
            ExprType::String,
        )]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> Result<ExprValue, String> {
        let [ExprArg::String(text), ExprArg::String(pattern), ExprArg::String(replacement)] = args else {
            return Err("org.maplibre.regex-replace expects (string, string, string)".into());
        };
        let re = self.cache.get_or_compile(pattern)?;
        Ok(ExprValue::String(re.replace_all(text, *replacement).into_owned()))
    }
}
