use crate::layer::{PropertyScope, StyleLayerType};
use crate::layers::{Background, Fill};
use crate::property::set::Transitionable;
use crate::property::table::{PropertyTable, PropertyVisitor};
use crate::property::value::StyleValue;

#[rustfmt::skip]
#[path = "spec_table_test.rs"]
mod spec;

#[test]
fn each_layer_type_s_table_has_the_spec_s_properties_in_its_slots() {
    for (layer_type, table, spec) in spec::SPEC_TABLES {
        assert_eq!(table.iter().copied().collect::<Vec<_>>(), spec, "{layer_type}");
    }
}

#[test]
fn each_layer_type_s_table_finds_each_property_by_name_in_its_slot() {
    for (layer_type, table, spec) in spec::SPEC_TABLES {
        for (slot, info) in spec.iter().enumerate() {
            assert_eq!(table.find(info.name, None), Some(slot), "{layer_type}: {}", info.name);
        }
    }
}

struct ScopeOfField;

impl<S> PropertyVisitor<S> for ScopeOfField {
    type Output = PropertyScope;

    fn paint<V: StyleValue>(
        self,
        _: fn(&S) -> &Transitionable<V>,
        _: fn(&mut S) -> &mut Transitionable<V>,
    ) -> PropertyScope {
        PropertyScope::Paint
    }

    fn layout<V: StyleValue>(self, _: fn(&S) -> &V, _: fn(&mut S) -> &mut V) -> PropertyScope {
        PropertyScope::Layout
    }
}

#[test]
fn a_slot_visits_the_field_of_its_half_of_the_table_and_a_slot_past_the_last_visits_nothing() {
    let fill: fn(usize, ScopeOfField) -> Option<PropertyScope> = Fill::visit_property;
    let background: fn(usize, ScopeOfField) -> Option<PropertyScope> = Background::visit_property;
    let slot_of = |table: &PropertyTable, name| table.find(name, None).unwrap();
    let past_the_last = |table: &PropertyTable| table.iter().count();
    let cases = [
        ("fill", fill, slot_of(Fill::PROPERTIES, "fill-color"), Some(PropertyScope::Paint)),
        ("fill", fill, slot_of(Fill::PROPERTIES, "fill-sort-key"), Some(PropertyScope::Layout)),
        ("fill", fill, past_the_last(Fill::PROPERTIES), None),
        ("background", background, past_the_last(Background::PROPERTIES), None),
    ];
    for (layer_type, visit_property, slot, scope) in cases {
        assert_eq!(visit_property(slot, ScopeOfField), scope, "{layer_type}, slot {slot}");
    }
}
