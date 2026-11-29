use crate::expression::forms::length::char_byte_offset;

// gtest: Utf8OpHelpers.unicodeLengthOnValidatedUtf8
#[test]
fn char_count() {
    assert_eq!("".chars().count(), 0);
    assert_eq!("Hello, world!".chars().count(), 13);
    assert_eq!("aäü".chars().count(), 3);
    assert_eq!("オオオ".chars().count(), 3);
    assert_eq!("𝄆𝄆".chars().count(), 2);
    assert_eq!("aöオ𝄆オöa".chars().count(), 7);
}

// gtest: Utf8OpHelpers.getUnicodeCharacterOffsetOnValidatedUtf8
#[test]
fn char_byte_offsets() {
    // edge case: empty string
    assert_eq!(char_byte_offset("", 0), 0);

    let s = "aöオ𝄆オöa";
    assert_eq!(char_byte_offset(s, 0), 0); // 'a'
    assert_eq!(char_byte_offset(s, 1), 1); // 'ö'
    assert_eq!(char_byte_offset(s, 2), 3); // 'オ'
    assert_eq!(char_byte_offset(s, 3), 6); // '𝄆'
    assert_eq!(char_byte_offset(s, 4), 10); // 'オ'
    assert_eq!(char_byte_offset(s, 5), 13); // 'ö'
    assert_eq!(char_byte_offset(s, 6), 15); // 'a'

    // Test out of bounds character offset (should return the string length)
    assert_eq!(char_byte_offset(s, 7), 16);
    assert_eq!(char_byte_offset(s, 12), 16);
    assert_eq!(char_byte_offset(s, 50000), 16);
}
