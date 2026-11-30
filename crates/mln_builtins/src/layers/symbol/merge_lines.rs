use mln_style::feature::GeometryCoordinate;
use mln_style::hash::HashMap;

use crate::layers::symbol::feature::SymbolFeature;

/// A line's end: the index of its feature's text among the distinct texts,
/// and the end point.
type End = (usize, i16, i16);

fn end(text: usize, point: GeometryCoordinate) -> End {
    (text, point.x, point.y)
}

/// The index of each feature's text among the distinct texts, if it has
/// one.
fn text_ids(features: &[SymbolFeature]) -> Vec<Option<usize>> {
    let mut ids: HashMap<&[char], usize> = HashMap::default();
    features
        .iter()
        .map(|feature| {
            let text = feature.formatted_text.as_ref()?.text();
            let next = ids.len();
            Some(*ids.entry(text).or_insert(next))
        })
        .collect()
}

/// The first line of `features[index]`.
fn first_line(features: &mut [SymbolFeature], index: usize) -> &mut Vec<GeometryCoordinate> {
    &mut features[index].geometry[0]
}

/// Moves the first line of `features[from]` onto the end of the one of
/// `features[to]`, which ends where it starts.
fn append(features: &mut [SymbolFeature], to: usize, from: usize) {
    let tail = std::mem::take(first_line(features, from));
    let line = first_line(features, to);
    line.pop();
    line.extend(tail);
}

/// Moves the first line of `features[from]` onto the start of the one of
/// `features[to]`, which starts where it ends.
fn prepend(features: &mut [SymbolFeature], to: usize, from: usize) {
    let mut head = std::mem::take(first_line(features, from));
    head.pop();
    first_line(features, to).splice(..0, head);
}

/// Joins the first lines of features with the same text where one ends and
/// another starts. The joined line takes the place of one of them, and the
/// others are left empty.
pub(crate) fn merge_lines(features: &mut [SymbolFeature]) {
    let text_ids = text_ids(features);
    // The features whose lines start, and end, at an end.
    let mut by_start: HashMap<End, usize> = HashMap::default();
    let mut by_end: HashMap<End, usize> = HashMap::default();

    for (k, text) in text_ids.into_iter().enumerate() {
        // TODO: the key should include the text's formatting, so that lines
        // whose text is formatted differently don't merge.
        let Some(text) = text else { continue };
        let Some(line) = features[k].geometry.first() else { continue };
        let (Some(&first), Some(&last)) = (line.first(), line.last()) else { continue };
        let (start, finish) = (end(text, first), end(text, last));

        match (by_end.get(&start).copied(), by_start.get(&finish).copied()) {
            (Some(before), Some(after)) if before != after => {
                // The line joins two others: join all three into the one
                // before.
                prepend(features, after, k);
                append(features, before, after);
                by_end.remove(&start);
                by_start.remove(&finish);
                if let Some(&last) = features[before].geometry[0].last() {
                    by_end.insert(end(text, last), before);
                }
            }
            (Some(before), _) => {
                append(features, before, k);
                by_end.remove(&start);
                by_end.insert(finish, before);
            }
            (None, Some(after)) => {
                prepend(features, after, k);
                by_start.remove(&finish);
                by_start.insert(start, after);
            }
            (None, None) => {
                by_start.insert(start, k);
                by_end.insert(finish, k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mln_engine::text::glyph::GlyphIDType;
    use mln_engine::text::{SectionOptions, TaggedString};
    use mln_style::feature::GeometryCollection;
    use mln_style::geometry::FeatureType;

    use super::*;
    use crate::layers::test_support::{TestFeature, collection};

    fn labeled(geometry: GeometryCollection, text: &str) -> SymbolFeature {
        let mut feature = SymbolFeature::new(&TestFeature::new(FeatureType::LineString, &geometry), geometry);
        let options = SectionOptions::new(1.0, Vec::new(), GlyphIDType::FontPBF, None);
        feature.formatted_text = Some(TaggedString::new(text.chars().collect(), options));
        feature
    }

    type Line<'a> = &'a [(i16, i16)];

    #[test]
    fn lines_with_the_same_text_join_where_one_ends_and_another_starts() {
        let empty: Line<'_> = &[];
        for (input, expected) in [
            (
                vec![
                    (&[(0, 0), (1, 0), (2, 0)][..], "a"),
                    (&[(4, 0), (5, 0), (6, 0)], "b"),
                    (&[(8, 0), (9, 0)], "a"),
                    (&[(2, 0), (3, 0), (4, 0)], "a"),
                    (&[(6, 0), (7, 0), (8, 0)], "a"),
                    (&[(5, 0), (6, 0)], "a"),
                ],
                vec![
                    &[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)][..],
                    &[(4, 0), (5, 0), (6, 0)],
                    &[(5, 0), (6, 0), (7, 0), (8, 0), (9, 0)],
                    empty,
                    empty,
                    empty,
                ],
            ),
            // A line that joins two others at both its ends.
            (
                vec![
                    (&[(0, 0), (1, 0), (2, 0)][..], "a"),
                    (&[(4, 0), (5, 0), (6, 0)], "a"),
                    (&[(2, 0), (3, 0), (4, 0)], "a"),
                ],
                vec![&[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0)][..], empty, empty],
            ),
            // Lines that close a circle.
            (
                vec![(&[(0, 0), (1, 0), (2, 0)][..], "a"), (&[(2, 0), (3, 0), (4, 0)], "a"), (&[(4, 0), (0, 0)], "a")],
                vec![&[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (0, 0)][..], empty, empty],
            ),
            (vec![(empty, "a")], vec![empty]),
        ] {
            let mut features: Vec<SymbolFeature> =
                input.iter().map(|&(line, text)| labeled(collection(&[line]), text)).collect();
            merge_lines(&mut features);
            let merged: Vec<GeometryCollection> = features.into_iter().map(|feature| feature.geometry).collect();
            let expected: Vec<GeometryCollection> = expected.iter().map(|line| collection(&[line])).collect();
            assert_eq!(merged, expected, "{input:?}");
        }
    }

    #[test]
    fn a_feature_without_lines_is_left_alone() {
        let mut features = vec![labeled(GeometryCollection::new(), "a")];
        merge_lines(&mut features);
        assert_eq!(features[0].geometry, GeometryCollection::new());
    }
}
