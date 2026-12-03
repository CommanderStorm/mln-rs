// A JSON-like value that, unlike serde_json::Value, distinguishes
// u64/i64/f64: the expression and conversion code depends on that
// distinction.

/// An object's members, iterated in key order, so that serializing one is
/// deterministic.
pub type ValueObject = crate::collections::VecMap<String, Value>;

/// A feature property's or a style value's JSON-like value.
#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Uint(u64),
    Int(i64),
    Double(f64),
    String(String),
    Array(Vec<Value>),
    Object(ValueObject),
}

/// A [`Value`] that borrows its string, array or object from the feature
/// or map that holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueRef<'a> {
    Null,
    Bool(bool),
    Uint(u64),
    Int(i64),
    Double(f64),
    String(&'a str),
    Array(&'a [Value]),
    Object(&'a ValueObject),
}

impl<'a> From<&'a Value> for ValueRef<'a> {
    fn from(value: &'a Value) -> Self {
        match value {
            Value::Null => ValueRef::Null,
            Value::Bool(v) => ValueRef::Bool(*v),
            Value::Uint(v) => ValueRef::Uint(*v),
            Value::Int(v) => ValueRef::Int(*v),
            Value::Double(v) => ValueRef::Double(*v),
            Value::String(v) => ValueRef::String(v),
            Value::Array(v) => ValueRef::Array(v),
            Value::Object(v) => ValueRef::Object(v),
        }
    }
}

impl From<ValueRef<'_>> for Value {
    fn from(value: ValueRef<'_>) -> Self {
        match value {
            ValueRef::Null => Value::Null,
            ValueRef::Bool(v) => Value::Bool(v),
            ValueRef::Uint(v) => Value::Uint(v),
            ValueRef::Int(v) => Value::Int(v),
            ValueRef::Double(v) => Value::Double(v),
            ValueRef::String(v) => Value::String(v.to_owned()),
            ValueRef::Array(v) => Value::Array(v.to_vec()),
            ValueRef::Object(v) => Value::Object(v.clone()),
        }
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Value::Uint(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Double(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::String(v.to_owned())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::String(v)
    }
}
impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Value::Array(v)
    }
}
impl From<ValueObject> for Value {
    fn from(v: ValueObject) -> Self {
        Value::Object(v)
    }
}
