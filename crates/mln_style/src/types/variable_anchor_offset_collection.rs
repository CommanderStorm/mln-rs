use crate::feature::Value;
use crate::interpolate::Interpolate;
use crate::string::to_string_double;
use crate::types::SymbolAnchorType;

#[derive(Clone, Copy, Debug, PartialEq, mln_wire::Wire)]
pub struct AnchorOffsetPair {
    pub anchor_type: SymbolAnchorType,
    pub offset: [f32; 2],
}

impl AnchorOffsetPair {
    #[must_use]
    pub fn new(anchor_type: SymbolAnchorType, offset: [f32; 2]) -> Self {
        AnchorOffsetPair { anchor_type, offset }
    }
}

#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct VariableAnchorOffsetCollection {
    anchor_offsets: Vec<AnchorOffsetPair>,
}

impl VariableAnchorOffsetCollection {
    #[must_use]
    pub fn new(values: Vec<AnchorOffsetPair>) -> Self {
        VariableAnchorOffsetCollection { anchor_offsets: values }
    }

    #[must_use]
    pub fn offset_by_anchor(&self, anchor_type: &SymbolAnchorType) -> [f32; 2] {
        for entry in &self.anchor_offsets {
            if *anchor_type == entry.anchor_type {
                return entry.offset;
            }
        }

        [0.0, 0.0]
    }

    #[must_use]
    pub fn serialize(&self) -> Value {
        let mut serialized = Vec::new();
        for entry in &self.anchor_offsets {
            serialized.push(Value::String(entry.anchor_type.as_str().to_owned()));
            let offset = vec![Value::Double(f64::from(entry.offset[0])), Value::Double(f64::from(entry.offset[1]))];
            serialized.push(Value::Array(offset));
        }
        Value::Array(serialized)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor_offsets.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.anchor_offsets.len()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, AnchorOffsetPair> {
        self.anchor_offsets.iter()
    }

    /// Interpolates the offsets of matching anchors. Fails when the
    /// collections' lengths or anchors differ.
    pub fn interpolate(a: &Self, b: &Self, t: f64) -> Result<Self, String> {
        if a.len() != b.len() {
            return Err(format!("Cannot interpolate values of different length. from: {a}, to: {b}"));
        }
        let mut offset_map = Vec::with_capacity(a.len());
        for index in 0..a.len() {
            let a_pair = &a[index];
            let b_pair = &b[index];
            if a_pair.anchor_type != b_pair.anchor_type {
                return Err(format!(
                    "Cannot interpolate values containing mismatched anchors. index: {}, from: {}, to: {}",
                    index,
                    a_pair.anchor_type.as_str(),
                    b_pair.anchor_type.as_str()
                ));
            }
            let offset = a_pair.offset.interpolate(&b_pair.offset, t);
            offset_map.push(AnchorOffsetPair::new(a_pair.anchor_type, offset));
        }

        Ok(VariableAnchorOffsetCollection::new(offset_map))
    }
}

/// The collection as JSON, an array of anchor names each followed by its
/// offset, with ECMAScript's number formatting, as `to-string` writes it.
impl std::fmt::Display for VariableAnchorOffsetCollection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[")?;
        for (i, entry) in self.anchor_offsets.iter().enumerate() {
            let separator = if i == 0 { "" } else { "," };
            let [x, y] = entry.offset.map(|v| to_string_double(v.into()));
            write!(f, "{separator}\"{}\",[{x},{y}]", entry.anchor_type.as_str())?;
        }
        f.write_str("]")
    }
}

impl std::ops::Index<usize> for VariableAnchorOffsetCollection {
    type Output = AnchorOffsetPair;
    fn index(&self, index: usize) -> &AnchorOffsetPair {
        &self.anchor_offsets[index]
    }
}

impl<'a> IntoIterator for &'a VariableAnchorOffsetCollection {
    type Item = &'a AnchorOffsetPair;
    type IntoIter = std::slice::Iter<'a, AnchorOffsetPair>;
    fn into_iter(self) -> Self::IntoIter {
        self.anchor_offsets.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversion::{Converter, Convertible, Error};
    use crate::expression::{EvaluationContext, Functions};
    use crate::property::convert::convert_property_value;
    use crate::property::value::PropertyValue;

    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn parse(text: &str) -> Result<VariableAnchorOffsetCollection, String> {
        let mut error = Error::default();
        <VariableAnchorOffsetCollection as Converter>::convert(&Convertible::from(&json(text)), &mut error)
            .ok_or(error.message)
    }

    fn collection(pairs: &[(SymbolAnchorType, [f32; 2])]) -> VariableAnchorOffsetCollection {
        VariableAnchorOffsetCollection::new(
            pairs.iter().map(|&(anchor, offset)| AnchorOffsetPair::new(anchor, offset)).collect(),
        )
    }

    #[test]
    fn an_anchor_without_an_offset_has_none() {
        let c = VariableAnchorOffsetCollection::new(vec![
            AnchorOffsetPair::new(SymbolAnchorType::Top, [1.0, 2.0]),
            AnchorOffsetPair::new(SymbolAnchorType::Left, [3.0, 4.0]),
        ]);
        assert_eq!(c.offset_by_anchor(&SymbolAnchorType::Left), [3.0, 4.0]);
        assert_eq!(c.offset_by_anchor(&SymbolAnchorType::Bottom), [0.0, 0.0]);
        assert_eq!(c.to_string(), r#"["top",[1,2],"left",[3,4]]"#);
    }

    #[test]
    fn converts_and_writes_back_anchor_offset_pairs() {
        let text = r#"["left",[1,2],"top",[0,0]]"#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed, collection(&[(SymbolAnchorType::Left, [1.0, 2.0]), (SymbolAnchorType::Top, [0.0, 0.0])]));
        assert_eq!(parsed.to_string(), text);
        for (text, message) in [
            ("{}", "value must be an array"),
            ("[]", "array must contain an even number of elements"),
            (r#"["test", [1, 2]]"#, "anchor must be a valid anchor value"),
            (r#"["top", "left"]"#, "anchor offset must be an array"),
            (r#"["top", [1, 2, 3]]"#, "anchor offset must have two elements"),
            (r#"["top", ["test", "test"]]"#, "anchor offset must have two numbers"),
        ] {
            assert_eq!(parse(text), Err(message.to_owned()), "{text}");
        }
    }

    /// An expression's literal collections fail to parse with a message
    /// that names the bad value.
    #[test]
    fn converts_an_expression_of_collections() {
        let convert = |text: &str| {
            let mut error = Error::default();
            convert_property_value::<VariableAnchorOffsetCollection>(
                &Convertible::from(&json(text)),
                &mut error,
                true,
                false,
                true,
                &Functions::with_builtins(),
            )
            .ok_or(error.message)
        };
        let interpolated = convert(
            r#"["interpolate", ["linear"], ["zoom"], 0, ["literal", ["left", [0, 0]]], 1, ["literal", ["left", [10, 20]]]]"#,
        );
        let Ok(PropertyValue::Expression(expression)) = interpolated else { panic!("{interpolated:?}") };
        let evaluated = expression.evaluate(&EvaluationContext::new(0.5), VariableAnchorOffsetCollection::default());
        assert_eq!(evaluated, collection(&[(SymbolAnchorType::Left, [5.0, 10.0])]));

        for (start, message) in [
            (
                r#"["left"]"#,
                r#"[4]: Invalid variableAnchorOffset value ["left"]: expected an array containing an even number of values."#,
            ),
            (
                r#"["left", [10]]"#,
                r#"[4]: Invalid variableAnchorOffset value ["left",[10]]: expected a string value as the first and an array with two elements as the second element of each pair."#,
            ),
            (
                r#"["test", [0, 0]]"#,
                r#"[4]: Invalid variableAnchorOffsetCollection value ["test",[0,0]]: unknown anchor type 'test'"#,
            ),
        ] {
            let text = format!(
                r#"["interpolate", ["linear"], ["zoom"], 0, ["literal", {start}], 1, ["literal", ["left", [10, 20]]]]"#
            );
            assert_eq!(convert(&text).err().as_deref(), Some(message), "{start}");
        }
    }

    #[test]
    fn interpolates_the_offsets_of_matching_anchors() {
        let (top, bottom) = (SymbolAnchorType::Top, SymbolAnchorType::Bottom);
        let from = collection(&[(top, [0.0, 0.0]), (bottom, [2.0, 2.0])]);
        let to = collection(&[(top, [1.0, 1.0]), (bottom, [4.0, 4.0])]);
        assert_eq!(
            VariableAnchorOffsetCollection::interpolate(&from, &to, 0.5),
            Ok(collection(&[(top, [0.5, 0.5]), (bottom, [3.0, 3.0])]))
        );
        let only_top = collection(&[(top, [0.0, 0.0])]);
        for to in [collection(&[(bottom, [1.0, 1.0])]), to] {
            assert!(VariableAnchorOffsetCollection::interpolate(&only_top, &to, 0.5).is_err(), "{to}");
        }
    }
}
