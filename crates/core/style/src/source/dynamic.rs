//! Runtime-defined style source types and JSON-backed source data.

use std::any::Any;
use std::sync::{Arc, OnceLock};

use crate::conversion::{Convertible, Error, value_to_json};
use crate::expression::Functions;
use crate::feature::{Value, ValueObject};
use crate::source::{ErasedDescription, ErasedSource, ErasedStyleSourceType, Source, SourceTypeInfo};

/// Validates a dynamic source's style JSON object.
pub type DynamicSourceParser = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Why a dynamic source type description failed validation.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DynamicSourceError {
    #[error("dynamic source type name must not be empty")]
    EmptySourceName,
}

/// Converts a [`Convertible`] tree recursively into a [`Value`].
fn convertible_to_value(value: &Convertible<'_>) -> Result<Value, Error> {
    if value.is_undefined() {
        return Ok(Value::Null);
    }
    if value.is_array() {
        let len = value.array_length();
        let mut items = Vec::with_capacity(len);
        for i in 0..len {
            items.push(convertible_to_value(&value.array_member(i))?);
        }
        return Ok(Value::Array(items));
    }
    if value.is_object() {
        let mut obj = ValueObject::new();
        let mut err: Option<Error> = None;
        let each_err = value.each_member(|key, member| match convertible_to_value(member) {
            Ok(v) => {
                obj.insert(key.to_owned(), v);
                None
            }
            Err(e) => {
                err = Some(e.clone());
                Some(e)
            }
        });
        if let Some(e) = each_err.or(err) {
            return Err(e);
        }
        return Ok(Value::Object(obj));
    }
    Ok(value.to_value().unwrap_or(Value::Null))
}

/// A validated, process-lifetime runtime-defined style source type.
pub struct DynamicStyleSourceType {
    info: SourceTypeInfo,
    parser: Option<DynamicSourceParser>,
    self_ref: OnceLock<&'static Self>,
}

impl std::fmt::Debug for DynamicStyleSourceType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicStyleSourceType")
            .field("info", &self.info)
            .field("has_parser", &self.parser.is_some())
            .finish_non_exhaustive()
    }
}

impl DynamicStyleSourceType {
    /// Validates `info` and leaks a process-lifetime [`DynamicStyleSourceType`].
    /// Validation runs before leaking so invalid descriptors never leak.
    pub fn leak(
        info: SourceTypeInfo,
        parser: Option<DynamicSourceParser>,
    ) -> Result<&'static Self, DynamicSourceError> {
        if info.name.is_empty() {
            return Err(DynamicSourceError::EmptySourceName);
        }
        let leaked: &'static Self =
            Box::leak(Box::new(DynamicStyleSourceType { info, parser, self_ref: OnceLock::new() }));
        let _ = leaked.self_ref.set(leaked);
        Ok(leaked)
    }

    fn static_ref(&self) -> &'static Self {
        self.self_ref.get().copied().unwrap_or_else(|| {
            static EMPTY: OnceLock<DynamicStyleSourceType> = OnceLock::new();
            EMPTY.get_or_init(|| DynamicStyleSourceType {
                info: SourceTypeInfo { name: "", layer_kind: crate::layer::SourceKind::None, from_json: false },
                parser: None,
                self_ref: OnceLock::new(),
            })
        })
    }

    #[must_use]
    pub fn info(&self) -> SourceTypeInfo {
        self.info
    }

    /// Creates a [`Source`] of this type from pre-validated options JSON.
    #[must_use]
    pub fn create_source(&self, id: &str, options_json: impl Into<Arc<str>>) -> Source {
        Source::from_erased(
            id,
            Arc::new(DynamicSourceData {
                options_json: options_json.into(),
                description: None,
                load: 0,
                source_type: self.static_ref(),
            }),
        )
    }
}

/// The style data of a dynamic source: its options JSON, description, and load
/// counter.
#[derive(Clone)]
pub struct DynamicSourceData {
    options_json: Arc<str>,
    description: Option<ErasedDescription>,
    load: u64,
    source_type: &'static DynamicStyleSourceType,
}

impl DynamicSourceData {
    #[must_use]
    pub fn new(source_type: &'static DynamicStyleSourceType, options_json: impl Into<Arc<str>>) -> Self {
        DynamicSourceData { options_json: options_json.into(), description: None, load: 0, source_type }
    }

    /// Recovers `source`'s data as a [`DynamicSourceData`], or `None` for
    /// another source type.
    #[must_use]
    pub fn recover(source: &Source) -> Option<&Self> {
        let any: &dyn Any = source.data();
        any.downcast_ref()
    }

    #[must_use]
    pub fn options_json(&self) -> &str {
        &self.options_json
    }

    #[must_use]
    pub fn dynamic_type(&self) -> &'static DynamicStyleSourceType {
        self.source_type
    }

    #[must_use]
    pub fn description_as<D: Any>(&self) -> Option<&D> {
        self.description.as_deref()?.downcast_ref()
    }
}

impl ErasedSource for DynamicSourceData {
    fn source_type(&self) -> &'static dyn ErasedStyleSourceType {
        self.source_type
    }

    fn load(&self) -> u64 {
        self.load
    }

    fn description(&self) -> Option<&ErasedDescription> {
        self.description.as_ref()
    }

    fn with_description(&self, description: Option<ErasedDescription>) -> Arc<dyn ErasedSource> {
        Arc::new(DynamicSourceData {
            options_json: Arc::clone(&self.options_json),
            description,
            load: self.load,
            source_type: self.source_type,
        })
    }
}

impl ErasedStyleSourceType for DynamicStyleSourceType {
    fn info(&self) -> SourceTypeInfo {
        self.info
    }

    fn create_from_json(
        &self,
        id: &str,
        value: &Convertible<'_>,
        _functions: &Arc<Functions>,
        error: &mut Error,
    ) -> Option<Source> {
        let val = match convertible_to_value(value) {
            Ok(v) => v,
            Err(e) => {
                *error = e;
                return None;
            }
        };
        let json = match serde_json::to_string(&value_to_json(&val)) {
            Ok(s) => s,
            Err(e) => {
                error.message = format!("failed to serialize source options: {e}");
                return None;
            }
        };
        if let Some(parser) = &self.parser
            && let Err(msg) = parser(&json)
        {
            error.message = msg;
            return None;
        }
        Some(self.create_source(id, json))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::SourceKind;
    use crate::registry::StyleRegistry;
    use crate::style::Style;

    #[test]
    fn leak_rejects_empty_source_name() {
        let err = DynamicStyleSourceType::leak(
            SourceTypeInfo { name: "", layer_kind: SourceKind::Geometry, from_json: true },
            None,
        )
        .unwrap_err();
        assert_eq!(err, DynamicSourceError::EmptySourceName);
    }

    #[test]
    fn dynamic_source_parses_json_runs_validator_and_carries_description() {
        let parser: DynamicSourceParser = Arc::new(|json| {
            let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
            if v.get("url").and_then(serde_json::Value::as_str).is_some() {
                Ok(())
            } else {
                Err("missing required 'url' string".to_owned())
            }
        });
        let source_type = DynamicStyleSourceType::leak(
            SourceTypeInfo { name: "test:dyn-source", layer_kind: SourceKind::Geometry, from_json: true },
            Some(parser),
        )
        .unwrap();

        let types: [&'static dyn ErasedStyleSourceType; 1] = [source_type];
        let registry = Arc::new(StyleRegistry::new(Functions::with_builtins(), [], types, [], []));

        let ok_style = Style::from_json(
            &registry,
            r#"{"version":8,"sources":{"s":{"type":"test:dyn-source","url":"https://example.test/{z}/{x}/{y}"}},"layers":[]}"#,
        )
        .unwrap();
        let src = ok_style.source("s").unwrap();
        let data = DynamicSourceData::recover(src).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(data.options_json()).unwrap();
        assert_eq!(parsed["url"], "https://example.test/{z}/{x}/{y}");
        assert!(data.description_as::<u32>().is_none());

        let with_desc = data.with_description(Some(Arc::new(42u32)));
        let src_with_desc = Source::from_erased("s", with_desc);
        assert_eq!(DynamicSourceData::recover(&src_with_desc).unwrap().description_as::<u32>(), Some(&42u32));

        let bad_style =
            Style::from_json(&registry, r#"{"version":8,"sources":{"s":{"type":"test:dyn-source"}},"layers":[]}"#)
                .unwrap();
        assert!(bad_style.source("s").is_none());
    }
}
