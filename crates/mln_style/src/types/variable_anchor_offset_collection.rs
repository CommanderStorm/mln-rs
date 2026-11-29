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
/// offset, with JavaScript's number formatting (GL JS's `toString()`).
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

    #[test]
    fn get_offset_by_anchor() {
        let c = VariableAnchorOffsetCollection::new(vec![
            AnchorOffsetPair::new(SymbolAnchorType::Top, [1.0, 2.0]),
            AnchorOffsetPair::new(SymbolAnchorType::Left, [3.0, 4.0]),
        ]);
        assert_eq!(c.offset_by_anchor(&SymbolAnchorType::Left), [3.0, 4.0]);
        assert_eq!(c.offset_by_anchor(&SymbolAnchorType::Bottom), [0.0, 0.0]);
        assert_eq!(c.to_string(), r#"["top",[1,2],"left",[3,4]]"#);
    }
}
