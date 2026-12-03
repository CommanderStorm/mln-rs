//! The locale services in the browser: its `Intl.Collator` and
//! `Intl.NumberFormat`, with the browser's locale data. The default locale is
//! the browser's.
//!
//! The collation keywords go to `Intl.Collator` as options, so they apply in
//! the default locale too; the resolved locale keeps those that the
//! collator's `resolvedOptions()` reports as applied. `Intl.NumberFormat`
//! rounds the double's exact binary value, so a decimal tie that the double
//! can't represent, such as 2.675, rounds by its nearest double (2.67).
//!
//! JavaScript objects stay on the thread that made them, so each thread keeps
//! its own `Intl` objects, made on first use.

use std::cmp::Ordering;
use std::collections::hash_map::Entry;

use js_sys::{Object, Reflect};
use wasm_bindgen::prelude::*;

use super::keywords::CollationKeywords;
use super::{FractionDigits, Sensitivity, Style, Unit, default_locale_override};
use crate::hash::HashMap;

mod intl {
    use js_sys::Object;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = Intl)]
        pub(super) type Collator;

        #[wasm_bindgen(constructor, js_namespace = Intl, catch)]
        pub(super) fn new(locales: &JsValue, options: &Object) -> Result<Collator, JsValue>;

        #[wasm_bindgen(method)]
        pub(super) fn compare(this: &Collator, lhs: &str, rhs: &str) -> f64;

        #[wasm_bindgen(method, js_name = resolvedOptions)]
        pub(super) fn resolved_options(this: &Collator) -> ResolvedCollatorOptions;

        pub(super) type ResolvedCollatorOptions;

        #[wasm_bindgen(method, getter)]
        pub(super) fn locale(this: &ResolvedCollatorOptions) -> String;

        #[wasm_bindgen(method, getter)]
        pub(super) fn collation(this: &ResolvedCollatorOptions) -> Option<String>;

        #[wasm_bindgen(method, getter, js_name = caseFirst)]
        pub(super) fn case_first(this: &ResolvedCollatorOptions) -> Option<String>;

        #[wasm_bindgen(method, getter)]
        pub(super) fn numeric(this: &ResolvedCollatorOptions) -> Option<bool>;
    }

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = Intl)]
        pub(super) type NumberFormat;

        #[wasm_bindgen(constructor, js_namespace = Intl, catch)]
        pub(super) fn new(locales: &JsValue, options: &Object) -> Result<NumberFormat, JsValue>;

        #[wasm_bindgen(method)]
        pub(super) fn format(this: &NumberFormat, number: f64) -> String;
    }
}

fn set(object: &Object, key: &str, value: impl Into<JsValue>) {
    // Setting a property of a plain object can't fail.
    let _ = Reflect::set(object, &JsValue::from_str(key), &value.into());
}

/// Makes an `Intl` object for a language tag, or for the default locale when
/// the tag is empty or `Intl` rejects it.
fn construct<T>(tag: &str, options: &Object, new: fn(&JsValue, &Object) -> Result<T, JsValue>) -> Result<T, String> {
    [tag, default_locale_override().unwrap_or_default()]
        .into_iter()
        .filter(|tag| !tag.is_empty())
        .find_map(|tag| new(&JsValue::from_str(tag), options).ok())
        .map_or_else(|| new(&JsValue::UNDEFINED, options), Ok)
        .map_err(|error| error.as_string().unwrap_or_else(|| format!("{error:?}")))
}

/// What makes an `Intl.Collator`.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CollatorSettings {
    tag: String,
    sensitivity: Sensitivity,
    keywords: CollationKeywords,
}

impl CollatorSettings {
    fn construct(&self) -> Result<intl::Collator, String> {
        let options = Object::new();
        // Never "search": see the collator contract in the parent module.
        set(&options, "usage", "sort");
        let sensitivity = match (self.sensitivity.diacritics, self.sensitivity.case) {
            (false, false) => "base",
            (false, true) => "case",
            (true, false) => "accent",
            (true, true) => "variant",
        };
        set(&options, "sensitivity", sensitivity);
        if let Some(collation) = &self.keywords.collation {
            set(&options, "collation", collation.as_str());
        }
        if let Some(case_first) = self.keywords.case_first {
            set(&options, "caseFirst", case_first.as_str());
        }
        if let Some(numeric) = self.keywords.numeric {
            set(&options, "numeric", numeric);
        }
        construct(&self.tag, &options, intl::Collator::new)
    }
}

thread_local! {
    #[expect(clippy::disallowed_types, reason = "thread-local !Send JS Intl.Collator cache on single-threaded wasm32")]
    static COLLATORS: std::cell::RefCell<HashMap<CollatorSettings, intl::Collator>> =
        std::cell::RefCell::new(HashMap::default());
    #[expect(clippy::disallowed_types, reason = "thread-local !Send JS Intl.NumberFormat cache on single-threaded wasm32")]
    static NUMBER_FORMATS: std::cell::RefCell<HashMap<NumberFormatSettings, intl::NumberFormat>> =
        std::cell::RefCell::new(HashMap::default());
}

/// An `Intl.Collator`'s settings, with the collator in each thread's cache.
pub(crate) struct Collator {
    settings: CollatorSettings,
    resolved_locale: String,
}

impl Collator {
    pub(crate) fn new(tag: &str, sensitivity: Sensitivity) -> Result<Self, String> {
        let settings = CollatorSettings { tag: tag.to_owned(), sensitivity, keywords: CollationKeywords::parse(tag) };
        let collator = settings.construct()?;
        let resolved = collator.resolved_options();
        let requested = &settings.keywords;
        let honored = CollationKeywords {
            collation: requested.collation.clone().filter(|collation| resolved.collation().as_ref() == Some(collation)),
            case_first: requested
                .case_first
                .filter(|case_first| resolved.case_first().as_deref() == Some(case_first.as_str())),
            numeric: requested.numeric.filter(|numeric| resolved.numeric() == Some(*numeric)),
        };
        let locale = resolved.locale();
        let resolved_locale = honored.append_to(locale.split("-u-").next().unwrap_or_default());
        COLLATORS.with_borrow_mut(|collators| collators.insert(settings.clone(), collator));
        Ok(Collator { settings, resolved_locale })
    }

    pub(crate) fn compare(&self, lhs: &str, rhs: &str) -> Ordering {
        COLLATORS.with_borrow_mut(|collators| {
            let collator = match collators.entry(self.settings.clone()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => match self.settings.construct() {
                    Ok(collator) => entry.insert(collator),
                    // Not in practice: `new` made one with these settings.
                    Err(_) => return lhs.cmp(rhs),
                },
            };
            collator.compare(lhs, rhs).partial_cmp(&0.0).unwrap_or(Ordering::Equal)
        })
    }

    pub(crate) fn resolved_locale(&self) -> &str {
        &self.resolved_locale
    }
}

/// An owned [`Style`].
#[derive(Clone, PartialEq, Eq, Hash)]
enum NumberStyle {
    Decimal,
    Currency(String),
    Unit(Unit),
}

/// What makes an `Intl.NumberFormat`.
#[derive(Clone, PartialEq, Eq, Hash)]
struct NumberFormatSettings {
    tag: String,
    style: NumberStyle,
    digits: FractionDigits,
}

impl NumberFormatSettings {
    fn construct(&self) -> Result<intl::NumberFormat, String> {
        let options = Object::new();
        match &self.style {
            NumberStyle::Decimal => set(&options, "style", "decimal"),
            NumberStyle::Currency(currency) => {
                set(&options, "style", "currency");
                set(&options, "currency", currency.as_str());
            }
            NumberStyle::Unit(unit) => {
                set(&options, "style", "unit");
                set(&options, "unit", unit.to_string());
                set(&options, "unitDisplay", "short");
            }
        }
        if let Some(min) = self.digits.min {
            set(&options, "minimumFractionDigits", min);
        }
        if let Some(max) = self.digits.max {
            set(&options, "maximumFractionDigits", max);
        }
        set(&options, "roundingMode", "halfEven");
        construct(&self.tag, &options, intl::NumberFormat::new)
    }
}

/// Formats with an `Intl.NumberFormat` in the decimal, currency or unit
/// style, which applies the default fraction limits itself.
pub(crate) fn format_number(
    number: f64,
    tag: &str,
    style: Style<'_>,
    digits: FractionDigits,
) -> Result<String, String> {
    let style = match style {
        Style::Decimal => NumberStyle::Decimal,
        Style::Currency(currency) => NumberStyle::Currency(currency.to_owned()),
        Style::Unit(unit) => NumberStyle::Unit(unit),
    };
    let settings = NumberFormatSettings { tag: tag.to_owned(), style, digits };
    NUMBER_FORMATS.with_borrow_mut(|formats| {
        let format = match formats.entry(settings) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let format = entry.key().construct()?;
                entry.insert(format)
            }
        };
        Ok(format.format(number))
    })
}
