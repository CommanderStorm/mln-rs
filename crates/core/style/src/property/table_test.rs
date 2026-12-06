use super::*;

#[test]
fn a_joined_table_has_the_paint_properties_then_the_layout_ones() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-color"), PropertyInfo::paint("fill-opacity")];
    const LAYOUT: &[PropertyInfo] = &[PropertyInfo::layout("fill-sort-key")];

    let table = PropertyTable::joined(&SetTable::new(PAINT, &[0, 1]), &SetTable::new(LAYOUT, &[0]));

    assert_eq!(
        table.iter().copied().collect::<Vec<_>>(),
        [PropertyInfo::paint("fill-color"), PropertyInfo::paint("fill-opacity"), PropertyInfo::layout("fill-sort-key")]
    );
}

#[test]
fn a_joined_table_finds_a_layout_property_in_its_slot_after_the_paint_ones() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-color"), PropertyInfo::paint("fill-opacity")];
    const LAYOUT: &[PropertyInfo] = &[PropertyInfo::layout("fill-sort-key")];

    let table = PropertyTable::joined(&SetTable::new(PAINT, &[0, 1]), &SetTable::new(LAYOUT, &[0]));

    assert_eq!(table.find("fill-sort-key", None), Some(2));
}

#[test]
fn a_lookup_with_a_scope_searches_only_that_scope() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-color")];
    const LAYOUT: &[PropertyInfo] = &[PropertyInfo::layout("fill-sort-key")];

    let table = PropertyTable::joined(&SetTable::new(PAINT, &[0]), &SetTable::new(LAYOUT, &[0]));

    assert_eq!(table.find("fill-color", Some(PropertyScope::Paint)), Some(0));
    assert_eq!(table.find("fill-color", Some(PropertyScope::Layout)), None);
    assert_eq!(table.find("fill-sort-key", Some(PropertyScope::Layout)), Some(1));
    assert_eq!(table.find("fill-sort-key", Some(PropertyScope::Paint)), None);
    assert_eq!(table.resolve("fill-color-transition", Some(PropertyScope::Paint)), Some((0, true)));
    assert_eq!(table.resolve("fill-color-transition", Some(PropertyScope::Layout)), None);
    assert_eq!(table.resolve("fill-color-transition", None), Some((0, true)));
}

#[test]
fn a_set_table_finds_a_property_through_its_slots_sorted_by_name() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-opacity"), PropertyInfo::paint("fill-color")];

    let table = PropertyTable::joined(&SetTable::new(PAINT, &[1, 0]), &SetTable::EMPTY);

    assert_eq!(table.find("fill-color", None), Some(1));
}

#[test]
fn a_name_a_table_lacks_is_not_found() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("line-color"), PropertyInfo::paint("line-width")];
    let table = PropertyTable::new(PAINT, &[0, 1]);

    for name in ["fill-color", "line-opacity", "text-color"] {
        assert_eq!(table.find(name, None), None, "{name}");
    }
}

#[test]
fn a_table_of_one_set_finds_its_properties() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("light-color"), PropertyInfo::paint("light-intensity")];

    let table = PropertyTable::new(PAINT, &[0, 1]);

    assert_eq!(table.find("light-intensity", None), Some(1));
}

#[test]
fn the_empty_set_table_has_no_properties() {
    assert_eq!(SetTable::EMPTY.len(), 0);
    assert!(SetTable::EMPTY.is_empty());
}

#[test]
#[should_panic(expected = "a paint and a layout property have the same name")]
fn joining_a_paint_and_a_layout_property_of_the_same_name_panics() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-color")];
    const LAYOUT: &[PropertyInfo] = &[PropertyInfo::layout("fill-color")];

    let _ = PropertyTable::joined(&SetTable::new(PAINT, &[0]), &SetTable::new(LAYOUT, &[0]));
}

#[test]
#[should_panic(expected = "a layout property collides with a paint property's transition")]
fn joining_a_layout_property_named_as_a_paint_transition_panics() {
    const PAINT: &[PropertyInfo] = &[PropertyInfo::paint("fill-color")];
    const LAYOUT: &[PropertyInfo] = &[PropertyInfo::layout("fill-color-transition")];

    let _ = PropertyTable::joined(&SetTable::new(PAINT, &[0]), &SetTable::new(LAYOUT, &[0]));
}
