use super::{decode, literal, literal_len};

fn base64(body: &str) -> Result<Vec<u8>, std::ops::Range<usize>> {
    let mut bytes = Vec::new();
    super::scan_base64(body, |byte| bytes.push(byte))?;
    Ok(bytes)
}

#[test]
fn padded_base64_decodes_the_rfc_4648_vectors() {
    for (encoded, expected) in [
        ("", ""),
        ("Zg==", "f"),
        ("Zm8=", "fo"),
        ("Zm9v", "foo"),
        ("Zm9vYg==", "foob"),
        ("Zm9vYmE=", "fooba"),
        ("Zm9vYmFy", "foobar"),
    ] {
        assert_eq!(base64(encoded).as_deref(), Ok(expected.as_bytes()));
    }
}

#[test]
fn canonical_base64_pads_only_the_last_group() {
    let bytes = [0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa];
    for (count, expected) in [
        (4, r#"b64"/+7dzA==""#),
        (5, r#"b64"/+7dzLs=""#),
        (6, r#"b64"/+7dzLuq""#),
    ] {
        assert_eq!(literal(&bytes[..count]), expected);
        assert_eq!(decode(expected).as_deref(), Some(&bytes[..count]));
    }
}

#[test]
fn invalid_base64_reports_the_symbol_or_missing_padding() {
    for (body, span) in [
        ("YQ", 2..2),
        ("YQ=", 2..3),
        ("Y===", 1..4),
        ("=AAA", 0..1),
        ("AA=A", 2..3),
        ("YQ==YQ==", 2..3),
        ("Zm8=AAAA", 3..4),
        ("Yf==", 1..2),
        ("Zm9=", 2..3),
        ("AAA-", 3..4),
        ("A!", 1..2),
        ("AAλ", 2..4),
        ("AAA🦀A", 3..7),
        ("Zm9v界", 4..7),
    ] {
        assert_eq!(base64(body), Err(span), "{body}");
    }
}

#[test]
fn byte_literals_choose_the_shorter_complete_spelling() {
    for (bytes, expected) in [
        (&b""[..], r#"b"""#),
        (&b"abcd"[..], r#"b"abcd""#),
        (&[0, 0], r#"b64"AAA=""#),
        (&[0, b'a', b'b'], r#"b"\x00ab""#),
        (&[0xff], r#"b"\xff""#),
        (&b"\""[..], r#"b"\x22""#),
        (&b"\\"[..], r#"b"\x5c""#),
    ] {
        assert_eq!(literal(bytes), expected);
        assert_eq!(literal_len(bytes), expected.len());
        assert_eq!(decode(expected).as_deref(), Some(bytes));
    }
}

#[test]
fn byte_literals_round_trip_every_single_byte_and_binary_data() {
    let all: Vec<_> = (0..=255).collect();
    for bytes in all.chunks(1).chain([all.as_slice()]) {
        let encoded = literal(bytes);
        assert_eq!(encoded.len(), literal_len(bytes));
        assert_eq!(decode(&encoded).as_deref(), Some(bytes));
    }
}

#[test]
fn byte_literals_reject_partial_tokens_and_invalid_encodings() {
    for invalid in [
        "b",
        "b64",
        "b\"",
        "b64\"",
        "abc",
        "b\"a\"a\"",
        "b\"\\\"",
        "b\"\\x7\"",
        "b\"\\xſ0\"",
        "b\"é\"",
        "b\"\n\"",
        "b\"\0\"",
        "b64\"YQ\"",
        "b64\"YQ=\"",
        "b64\"YR==\"",
        "b64\"____\"",
        "b64\"Y Q==\"",
        "b64\"=YQ=\"",
    ] {
        assert_eq!(decode(invalid), None, "{invalid:?}");
    }
    assert_eq!(decode(r#"b"\xFf"#), None);
    assert_eq!(decode(r#"b"\xFf""#), Some(vec![255]));
    assert_eq!(decode(r#"b64"+/8=""#), Some(vec![251, 255]));
}

proptest::proptest! {
    #[test]
    fn byte_literals_have_a_unique_round_trip(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..1024)) {
        let encoded = literal(&bytes);
        let decoded = decode(&encoded).expect("canonical literals decode");
        proptest::prop_assert_eq!(&decoded, &bytes);
        proptest::prop_assert_eq!(literal_len(&bytes), encoded.len());
        proptest::prop_assert_eq!(literal(&decoded), encoded);
    }
}

#[test]
fn both_literal_forms_fill_the_precomputed_payload_size() {
    for (token, expected) in [
        (r#"b"""#, &b""[..]),
        (r#"b64"""#, &b""[..]),
        (r#"b"xy\x00\xFf""#, &b"xy\x00\xff"[..]),
        (r#"b64"/w==""#, &[255][..]),
        (r#"b64"//8=""#, &[255, 255][..]),
        (r#"b64"////""#, &[255, 255, 255][..]),
    ] {
        assert_eq!(super::decoded_len(token), Some(expected.len()));
        let bytes = decode(token).unwrap();
        assert_eq!(bytes, expected);
        assert_eq!(
            bytes.capacity(),
            Vec::<u8>::with_capacity(expected.len()).capacity()
        );
    }
}
