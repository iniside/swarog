use crate::is_invisible;

#[test]
fn zero_width_and_direction_characters_are_invisible_and_text_is_not() {
    for c in [
        '\u{ad}', '\u{61c}', '\u{200b}', '\u{200d}', '\u{200f}', '\u{202e}', '\u{2060}', '\u{2066}', '\u{feff}',
    ] {
        assert!(is_invisible(c), "{:x}", c as u32);
    }
    for c in "Żółć ul. 3-go Maja 1/2, 東京 \u{a0}\u{2010}".chars() {
        assert!(!is_invisible(c), "{:x}", c as u32);
    }
}
