use super::{Cursor, Encoding, LineIndex};

#[test]
fn utf16_counts_a_character_outside_the_basic_plane_twice() {
    let text = "a = \"😀\"\nb = 1\n";
    let index = LineIndex::new(text, Encoding::Utf16);
    let after = text.find("\"\n").expect("closing quote");
    assert_eq!(index.position(after), (0, 7));
    assert_eq!(index.offset(0, 7), after);
    assert_eq!(index.position(text.find('b').expect("b")), (1, 0));
}

#[test]
fn utf8_counts_bytes() {
    let text = "é = 1\n";
    let index = LineIndex::new(text, Encoding::Utf8);
    assert_eq!(index.position(text.find('=').expect("=")), (0, 3));
    assert_eq!(index.offset(0, 3), 3);
}

#[test]
fn positions_past_the_end_are_clamped() {
    let text = "ab\ncd";
    let index = LineIndex::new(text, Encoding::Utf16);
    assert_eq!(index.offset(0, 99), 2);
    assert_eq!(index.offset(9, 0), text.len());
    assert_eq!(index.position(99), (1, 2));
}

#[test]
fn a_cursor_agrees_with_the_index() {
    let text = "a😀b\nxé\r\n\nlast";
    for encoding in [Encoding::Utf8, Encoding::Utf16] {
        let index = LineIndex::new(text, encoding);
        let mut cursor = Cursor::new(&index);
        for offset in (0..=text.len() + 2).filter(|o| text.is_char_boundary((*o).min(text.len()))) {
            assert_eq!(
                cursor.position(offset),
                index.position(offset),
                "at {offset}"
            );
        }
        assert_eq!(cursor.position(1), index.position(1));
    }
}

#[test]
fn a_lone_carriage_return_ends_a_line_as_the_protocol_counts() {
    let text = "a\rb\r\nc\n";
    let index = LineIndex::new(text, Encoding::Utf16);
    assert_eq!(index.position(text.find('b').expect("b")), (1, 0));
    assert_eq!(index.position(text.find('c').expect("c")), (2, 0));
    assert_eq!(index.offset(1, 0), 2);
}
