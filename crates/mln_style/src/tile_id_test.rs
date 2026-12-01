use super::*;

fn c(z: u8, x: u32, y: u32) -> CanonicalTileID {
    CanonicalTileID::new(z, x, y)
}

#[test]
fn ids_order_by_zoom_then_x_then_y() {
    let sorted = [c(0, 0, 0), c(1, 0, 1), c(1, 1, 0), c(4, 2, 3), c(4, 3, 2), c(5, 0, 0)];
    assert!(sorted.is_sorted_by(|a, b| a < b), "{sorted:?}");
}

#[test]
fn a_tile_is_a_child_of_its_ancestors_only() {
    let child = c(4, 2, 3);
    for ancestor in [c(3, 1, 1), c(2, 0, 0), c(1, 0, 0), c(0, 0, 0)] {
        assert!(child.is_child_of(&ancestor), "{ancestor}");
    }
    for other in [c(4, 2, 3), c(5, 4, 6), c(4, 2, 4), c(3, 2, 2), c(2, 1, 0), c(1, 0, 1)] {
        assert!(!child.is_child_of(&other), "{other}");
    }
}

/// At zoom 32, where a shift by the zoom difference to 0 overflows.
#[test]
fn the_deepest_tile_is_a_child_of_its_ancestors() {
    let max_child = c(32, u32::MAX, u32::MAX);
    assert!(!max_child.is_child_of(&max_child));
    for z in 0..32u8 {
        let xy = ((1u64 << z) - 1) as u32;
        assert!(max_child.is_child_of(&c(z, xy, xy)), "z = {z}");
    }
}

#[test]
fn scaled_to_is_the_ancestor_or_the_first_descendant() {
    let base = c(4, 5, 13);
    for (z, expected) in [
        (0, c(0, 0, 0)),
        (1, c(1, 0, 1)),
        (3, c(3, 2, 6)),
        (4, base),
        (5, c(5, 10, 26)),
        (18, c(18, 81920, 212_992)),
        (32, c(32, 1_342_177_280, 3_489_660_928)),
    ] {
        assert_eq!(base.scaled_to(z), expected, "z = {z}");
    }
}

#[test]
fn children_are_the_four_tiles_one_zoom_down() {
    assert_eq!(c(4, 2, 3).children(), [c(5, 4, 6), c(5, 4, 7), c(5, 5, 6), c(5, 5, 7)]);
    assert_eq!(c(0, 0, 0).children(), [c(1, 0, 0), c(1, 0, 1), c(1, 1, 0), c(1, 1, 1)]);
}

#[test]
fn displays_as_z_x_y() {
    assert_eq!(c(4, 2, 3).to_string(), "4/2/3");
}
