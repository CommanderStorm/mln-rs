//! The locale services on Apple platforms: Foundation's, with the system's
//! locale data. The default locale is the user's current locale.
//!
//! Foundation's localized comparison (`compare:options:range:locale:`) has
//! neither collation types nor a case-first setting, so a collator honors
//! only the `kn` extension, as `NSNumericSearch`: `co` and `kf` have no
//! effect, and its resolved locale leaves them out. Its case- and
//! diacritic-insensitive options select the strength.
//!
//! A number formats with Foundation's `NSNumberFormatter`, and a measure with
//! its `NSMeasurementFormatter`. The system's ICU, `libicucore`, has the
//! number skeletons that Safari's `Intl.NumberFormat` uses, but Apple counts
//! its C API as non-public, and App Store Connect refuses a binary that calls
//! it. Foundation has no unit for `day`, `week`, `month` and `year`, so
//! formatting them fails.
//!
//! Each use of Foundation drains an autorelease pool of its own: expressions
//! are evaluated on threads that have none, and Foundation hands its locales
//! and strings back through one.

#![expect(unsafe_code, reason = "Foundation through objc2 is the FFI here")]

use std::cmp::Ordering;
use std::sync::OnceLock;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{
    NSFormattingUnitStyle, NSLocale, NSMeasurement, NSMeasurementFormatter, NSMeasurementFormatterUnitOptions,
    NSNumber, NSNumberFormatter, NSNumberFormatterStyle, NSRange, NSString, NSStringCompareOptions, NSUnit,
    NSUnitAngle, NSUnitArea, NSUnitDuration, NSUnitInformationStorage, NSUnitLength, NSUnitMass, NSUnitSpeed,
    NSUnitTemperature, NSUnitVolume,
};

use super::keywords::CollationKeywords;
use super::{FractionDigits, Sensitivity, Style, Unit, default_locale_override};
use crate::hash::HashSet;

/// The language of an ICU locale identifier or a language tag.
fn language_of(identifier: &str) -> &str {
    identifier.split(['_', '-', '@']).next().unwrap_or_default()
}

/// The languages Foundation has locale data for.
fn available_languages() -> &'static HashSet<String> {
    static LANGUAGES: OnceLock<HashSet<String>> = OnceLock::new();
    LANGUAGES.get_or_init(|| {
        NSLocale::availableLocaleIdentifiers()
            .to_vec()
            .into_iter()
            .map(|identifier| language_of(&identifier.to_string()).to_owned())
            .collect()
    })
}

/// The locale a BCP 47 tag names, with its Unicode extensions as keywords,
/// unless the tag is empty or its language has no data.
fn named_locale(tag: &str) -> Option<Retained<NSLocale>> {
    if tag.is_empty() {
        return None;
    }
    let identifier = NSLocale::canonicalLocaleIdentifierFromString(&NSString::from_str(tag));
    let locale = NSLocale::localeWithLocaleIdentifier(&identifier);
    available_languages().contains(&locale.languageCode().to_string()).then_some(locale)
}

/// The locale a BCP 47 tag names, or the default locale when it names none.
fn resolve_locale(tag: &str) -> Retained<NSLocale> {
    named_locale(tag)
        .or_else(|| default_locale_override().and_then(named_locale))
        .unwrap_or_else(NSLocale::currentLocale)
}

/// A locale's language, script and region as a language tag, without its
/// keywords, which its identifier may carry after `@` or, since macOS 26, as
/// a `-u-` extension.
fn base_tag(locale: &NSLocale) -> String {
    let mut tag = locale.languageCode().to_string();
    if let Some(script) = locale.scriptCode() {
        tag.push('-');
        tag.push_str(&script.to_string());
    }
    #[expect(deprecated, reason = "regionCode needs macOS 13 and iOS 16")]
    if let Some(region) = locale.countryCode() {
        tag.push('-');
        tag.push_str(&region.to_string());
    }
    tag
}

/// A Foundation collator: a locale without keywords and the comparison's
/// options.
pub(crate) struct Collator {
    locale: Retained<NSLocale>,
    options: NSStringCompareOptions,
    resolved_locale: String,
}

impl Collator {
    #[expect(clippy::unnecessary_wraps, reason = "the other platforms' collators can fail")]
    pub(crate) fn new(tag: &str, sensitivity: Sensitivity) -> Result<Self, String> {
        let (language, locale) = autoreleasepool(|_| {
            let language = base_tag(&resolve_locale(tag));
            let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(&language));
            (language, locale)
        });

        let numeric = CollationKeywords::parse(tag).numeric;
        let mut options = NSStringCompareOptions::empty();
        if !sensitivity.case {
            options |= NSStringCompareOptions::CaseInsensitiveSearch;
        }
        if !sensitivity.diacritics {
            options |= NSStringCompareOptions::DiacriticInsensitiveSearch;
        }
        if numeric == Some(true) {
            options |= NSStringCompareOptions::NumericSearch;
        }
        let honored = CollationKeywords { numeric, ..CollationKeywords::default() };
        Ok(Collator { locale, options, resolved_locale: honored.append_to(&language) })
    }

    pub(crate) fn compare(&self, lhs: &str, rhs: &str) -> Ordering {
        let lhs = NSString::from_str(lhs);
        let rhs = NSString::from_str(rhs);
        let locale: &AnyObject = &self.locale;
        // SAFETY: the locale is an NSLocale, and the range is the whole
        // receiver.
        unsafe { lhs.compare_options_range_locale(&rhs, self.options, NSRange::new(0, lhs.length()), Some(locale)) }
            .into()
    }

    pub(crate) fn resolved_locale(&self) -> &str {
        &self.resolved_locale
    }
}

/// The Foundation unit that an ECMA-402 simple unit names. Foundation has no
/// unit for the calendar durations `day`, `week`, `month` and `year`.
fn foundation_unit(unit: &str) -> Result<Retained<NSUnit>, String> {
    macro_rules! unit {
        ($dimension:expr) => {
            Retained::into_super(Retained::into_super($dimension))
        };
    }
    Ok(match unit {
        "acre" => unit!(NSUnitArea::acres()),
        "hectare" => unit!(NSUnitArea::hectares()),
        "bit" => unit!(NSUnitInformationStorage::bits()),
        "byte" => unit!(NSUnitInformationStorage::bytes()),
        "kilobit" => unit!(NSUnitInformationStorage::kilobits()),
        "kilobyte" => unit!(NSUnitInformationStorage::kilobytes()),
        "megabit" => unit!(NSUnitInformationStorage::megabits()),
        "megabyte" => unit!(NSUnitInformationStorage::megabytes()),
        "gigabit" => unit!(NSUnitInformationStorage::gigabits()),
        "gigabyte" => unit!(NSUnitInformationStorage::gigabytes()),
        "terabit" => unit!(NSUnitInformationStorage::terabits()),
        "terabyte" => unit!(NSUnitInformationStorage::terabytes()),
        "petabyte" => unit!(NSUnitInformationStorage::petabytes()),
        "celsius" => unit!(NSUnitTemperature::celsius()),
        "fahrenheit" => unit!(NSUnitTemperature::fahrenheit()),
        "millimeter" => unit!(NSUnitLength::millimeters()),
        "centimeter" => unit!(NSUnitLength::centimeters()),
        "meter" => unit!(NSUnitLength::meters()),
        "kilometer" => unit!(NSUnitLength::kilometers()),
        "inch" => unit!(NSUnitLength::inches()),
        "foot" => unit!(NSUnitLength::feet()),
        "yard" => unit!(NSUnitLength::yards()),
        "mile" => unit!(NSUnitLength::miles()),
        "mile-scandinavian" => unit!(NSUnitLength::scandinavianMiles()),
        "nanosecond" => unit!(NSUnitDuration::nanoseconds()),
        "microsecond" => unit!(NSUnitDuration::microseconds()),
        "millisecond" => unit!(NSUnitDuration::milliseconds()),
        "second" => unit!(NSUnitDuration::seconds()),
        "minute" => unit!(NSUnitDuration::minutes()),
        "hour" => unit!(NSUnitDuration::hours()),
        "degree" => unit!(NSUnitAngle::degrees()),
        "fluid-ounce" => unit!(NSUnitVolume::fluidOunces()),
        "gallon" => unit!(NSUnitVolume::gallons()),
        "liter" => unit!(NSUnitVolume::liters()),
        "milliliter" => unit!(NSUnitVolume::milliliters()),
        "gram" => unit!(NSUnitMass::grams()),
        "kilogram" => unit!(NSUnitMass::kilograms()),
        "ounce" => unit!(NSUnitMass::ounces()),
        "pound" => unit!(NSUnitMass::poundsMass()),
        "stone" => unit!(NSUnitMass::stones()),
        _ => return Err(format!("Foundation has no unit {unit}")),
    })
}

/// The Foundation unit of a compound unit, for the ones Foundation has.
fn foundation_compound_unit(unit: &str, per: &str) -> Option<Retained<NSUnit>> {
    let speed = match (unit, per) {
        ("kilometer", "hour") => NSUnitSpeed::kilometersPerHour(),
        ("mile", "hour") => NSUnitSpeed::milesPerHour(),
        ("meter", "second") => NSUnitSpeed::metersPerSecond(),
        _ => return None,
    };
    Some(Retained::into_super(Retained::into_super(speed)))
}

/// A number formatter of a style, with the fraction digit limits and, for
/// currency, the currency, whose fraction digits Foundation gives.
fn number_formatter(
    locale: &NSLocale,
    style: NSNumberFormatterStyle,
    currency: Option<&str>,
    digits: FractionDigits,
) -> Retained<NSNumberFormatter> {
    let formatter = NSNumberFormatter::new();
    formatter.setLocale(Some(locale));
    formatter.setNumberStyle(style);
    let currency_digits = currency.map(|code| {
        formatter.setCurrencyCode(Some(&NSString::from_str(code)));
        u8::try_from(formatter.maximumFractionDigits()).unwrap_or(2)
    });
    let (min, max) = digits.resolve(currency_digits);
    formatter.setMinimumFractionDigits(min.into());
    formatter.setMaximumFractionDigits(max.into());
    formatter
}

fn format_with(formatter: &NSNumberFormatter, number: f64) -> Result<String, String> {
    // Foundation writes an infinity without the pattern's affixes, such as
    // a currency symbol, which ICU keeps.
    if number.is_infinite() {
        return Ok(if number > 0.0 {
            format!("{}∞{}", formatter.positivePrefix(), formatter.positiveSuffix())
        } else {
            format!("{}∞{}", formatter.negativePrefix(), formatter.negativeSuffix())
        });
    }
    formatter
        .stringFromNumber(&NSNumber::new_f64(number))
        .map(|text| text.to_string())
        .ok_or_else(|| format!("Foundation formatted no string for {number}"))
}

/// A measurement formatter with the short unit names that ICU's default unit
/// width gives, which Foundation calls medium, and that keeps the unit.
fn measurement_formatter(locale: &NSLocale, digits: FractionDigits) -> Retained<NSMeasurementFormatter> {
    let formatter = NSMeasurementFormatter::new();
    formatter.setLocale(Some(locale));
    formatter.setUnitOptions(NSMeasurementFormatterUnitOptions::ProvidedUnit);
    formatter.setUnitStyle(NSFormattingUnitStyle::Medium);
    formatter.setNumberFormatter(Some(&number_formatter(locale, NSNumberFormatterStyle::DecimalStyle, None, digits)));
    formatter
}

/// Formats a measure. A compound unit that Foundation has no unit for formats
/// as its numerator, a slash and its denominator's symbol, near CLDR's short
/// pattern for a unit per another in most locales. Foundation's localized
/// name of a unit alone is a long form, such as `hours`.
fn format_unit(number: f64, locale: &NSLocale, unit: Unit, digits: FractionDigits) -> Result<String, String> {
    let formatter = measurement_formatter(locale, digits);
    let compound = unit.per.and_then(|per| foundation_compound_unit(unit.unit, per));
    let per = if compound.is_some() { None } else { unit.per };
    let text = if unit.unit == "percent" {
        // ICU's `percent` stem doesn't scale the number, and the percent style
        // multiplies it by 100 unless told otherwise.
        let percent = number_formatter(locale, NSNumberFormatterStyle::PercentStyle, None, digits);
        percent.setMultiplier(Some(&NSNumber::new_i32(1)));
        format_with(&percent, number)?
    } else {
        let measured = match compound {
            Some(compound) => compound,
            None => foundation_unit(unit.unit)?,
        };
        let measurement = NSMeasurement::<NSUnit>::initWithDoubleValue_unit(NSMeasurement::alloc(), number, &measured);
        // SAFETY: an NSMeasurement of any unit type is an NSMeasurement, and
        // the formatter takes one whose unit is an NSUnit.
        let measurement: Retained<NSMeasurement> = unsafe { Retained::cast_unchecked(measurement) };
        // SAFETY: the measurement's unit is an NSUnit.
        unsafe { formatter.stringFromMeasurement(&measurement) }.to_string()
    };
    Ok(match per {
        Some(per) => {
            let per = foundation_unit(per)?;
            format!("{text}/{}", per.symbol())
        }
        None => text,
    })
}

/// Formats with Foundation's number and measurement formatters, which use the
/// system's locale data.
pub(crate) fn format_number(
    number: f64,
    tag: &str,
    style: Style<'_>,
    digits: FractionDigits,
) -> Result<String, String> {
    autoreleasepool(|_| {
        let locale = resolve_locale(tag);
        match style {
            Style::Decimal => {
                format_with(&number_formatter(&locale, NSNumberFormatterStyle::DecimalStyle, None, digits), number)
            }
            Style::Currency(code) => format_with(
                &number_formatter(&locale, NSNumberFormatterStyle::CurrencyStyle, Some(code), digits),
                number,
            ),
            Style::Unit(unit) => format_unit(number, &locale, unit, digits),
        }
    })
}
