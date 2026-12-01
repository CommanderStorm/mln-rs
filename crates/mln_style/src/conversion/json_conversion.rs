// The array and object accessors take any value: a non-array has length 0,
// a member past the end or of a non-array is null (undefined), and a
// non-object has no members. So a converter that skips a check gets an
// error or a default, not a panic.

use geojson::GeoJson;
use serde::Deserialize;

use super::convertible::{ConversionTraits, Convertible, Error};
use crate::feature::Value;

static NULL: serde_json::Value = serde_json::Value::Null;

impl ConversionTraits for serde_json::Value {
    fn is_undefined(&self) -> bool {
        self.is_null()
    }

    fn is_array(&self) -> bool {
        self.is_array()
    }

    fn array_length(&self) -> usize {
        match self {
            serde_json::Value::Array(a) => a.len(),
            _ => 0,
        }
    }

    fn array_member(&self, i: usize) -> Convertible<'_> {
        match self {
            serde_json::Value::Array(a) => Convertible::new(a.get(i).unwrap_or(&NULL)),
            _ => Convertible::new(&NULL),
        }
    }

    fn is_object(&self) -> bool {
        self.is_object()
    }

    fn object_member(&self, name: &str) -> Option<Convertible<'_>> {
        match self {
            serde_json::Value::Object(o) => o.get(name).map(|m| Convertible::new(m)),
            _ => None,
        }
    }

    fn each_member(&self, f: &mut dyn FnMut(&str, &Convertible<'_>) -> Option<Error>) -> Option<Error> {
        let serde_json::Value::Object(o) = self else {
            return None;
        };
        for (name, value) in o {
            let result = f(name, &Convertible::new(value));
            if result.is_some() {
                return result;
            }
        }
        None
    }

    fn to_bool(&self) -> Option<bool> {
        self.as_bool()
    }

    fn to_number(&self) -> Option<f32> {
        self.as_f64().map(|d| d as f32)
    }

    fn to_double(&self) -> Option<f64> {
        self.as_f64()
    }

    fn to_string(&self) -> Option<String> {
        self.as_str().map(str::to_owned)
    }

    fn to_value(&self) -> Option<Value> {
        match self {
            serde_json::Value::Null => Some(Value::Null),
            serde_json::Value::Bool(b) => Some(Value::Bool(*b)),
            serde_json::Value::String(s) => Some(Value::String(s.clone())),
            serde_json::Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    Some(Value::Uint(u))
                } else if let Some(i) = n.as_i64() {
                    Some(Value::Int(i))
                } else {
                    n.as_f64().map(Value::Double)
                }
            }
            serde_json::Value::Array(_) | serde_json::Value::Object(_) => None,
        }
    }

    fn to_geojson(&self, error: &mut Error) -> Option<GeoJson> {
        to_geojson(self, error)
    }
}

/// Converts `value` to GeoJSON, storing the conversion's error message in
/// `error` when it fails.
pub(crate) fn to_geojson(value: &serde_json::Value, error: &mut Error) -> Option<GeoJson> {
    match GeoJson::deserialize(value) {
        Ok(geojson) => Some(geojson),
        Err(e) => {
            error.message = e.to_string();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_each_json_type() {
        let v = json!({"a": [1, -2, 3.5, "s", true, null], "b": {"c": 1}});
        let c = Convertible::from(&v);
        assert!(c.is_object());
        assert!(!c.is_array());
        assert!(c.object_member("missing").is_none());
        let a = c.object_member("a").unwrap();
        assert!(a.is_array());
        assert_eq!(a.array_length(), 6);
        assert_eq!(a.array_member(0).to_value(), Some(Value::Uint(1)));
        assert_eq!(a.array_member(1).to_value(), Some(Value::Int(-2)));
        assert_eq!(a.array_member(2).to_value(), Some(Value::Double(3.5)));
        assert_eq!(a.array_member(2).to_number(), Some(3.5f32));
        assert_eq!(a.array_member(3).to_string(), Some("s".to_owned()));
        assert_eq!(a.array_member(3).to_number(), None);
        assert_eq!(a.array_member(4).to_bool(), Some(true));
        assert!(a.array_member(5).is_undefined());
        assert_eq!(a.array_member(5).to_value(), Some(Value::Null));
        assert_eq!(a.to_value(), None);
    }

    #[test]
    fn each_member_short_circuits() {
        let v = json!({"a": 1, "b": 2, "c": 3});
        let c = Convertible::from(&v);
        let mut seen = 0;
        let result = c.each_member(|name, _| {
            seen += 1;
            (name == "b").then(|| Error::new("stop"))
        });
        assert_eq!(result, Some(Error::new("stop")));
        assert_eq!(seen, 2);
    }

    // The accessors are total: they take any value.
    #[test]
    fn accessors_outside_their_preconditions() {
        let number = serde_json::json!(1);
        let c = Convertible::from(&number);
        assert_eq!(c.array_length(), 0);
        assert!(c.array_member(0).is_undefined());
        assert!(c.object_member("a").is_none());
        assert_eq!(c.each_member(|_, _| Some(Error::new("member"))), None);
        let array = serde_json::json!([1]);
        assert!(Convertible::from(&array).array_member(1).is_undefined());
    }
}
