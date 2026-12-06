use crate::emit_table::Entry;
use crate::rust::file;
use crate::spec::{Property, Scope};
use crate::types::snake;

/// The field of a root property, named as the property.
fn field(p: &Property) -> String {
    format!("properties.{}", snake(&p.name))
}

/// Emits the property table of a root object (`light` or `sky`), whose
/// type is `crate::{object_name}::{Object}`.
#[must_use]
pub(crate) fn emit(object_name: &str, properties: &[Property]) -> String {
    let owner = crate::types::camelize(object_name);
    let mut imports = crate::emit_table::imports();
    imports.push(format!("crate::{object_name}::{owner}"));
    let entries: Vec<Entry<'_>> =
        properties.iter().map(|property| Entry { property, scope: Scope::Paint, field: field(property) }).collect();
    file(imports, &crate::emit_table::emit(&owner, &entries))
}
