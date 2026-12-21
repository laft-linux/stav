//! Formats arbitrary UTF-8 and checks that formatting never panics, leaves
//! sources with errors alone, and, for valid sources, produces valid text
//! with the same meaning and comments that formats to itself.

#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use stav::{SyntaxElement, TokenKind};

fuzz_target!(|source: &str| {
    let Ok(formatted) = stav::format(source) else {
        assert!(!stav::parse(source).diagnostics.is_empty());
        return;
    };
    assert!(
        stav::parse(&formatted).diagnostics.is_empty(),
        "{formatted}"
    );
    assert_eq!(meaning(source), meaning(&formatted), "{formatted}");
    assert_eq!(stav::format(&formatted).as_deref(), Ok(formatted.as_str()));
});

/// Returns the nodes and tokens of `source` without layout, commas and the
/// leading `|` of sum types, and its comments. Byte literals compare by value.
fn meaning(source: &str) -> (Vec<String>, Vec<String>) {
    let parsed = stav::parse(source);
    let mut tree = Vec::new();
    let mut comments = Vec::new();
    let mut stack = vec![SyntaxElement::Node(parsed.tree.root())];
    while let Some(element) = stack.pop() {
        match element {
            SyntaxElement::Node(node) => {
                tree.push(format!("{:?}", node.kind()));
                let children: Vec<_> = node.children_with_tokens().collect();
                stack.extend(children.into_iter().rev());
            }
            SyntaxElement::Token(token) => match token.kind() {
                TokenKind::Comment | TokenKind::DocComment => {
                    comments.push(token.text().trim_end().to_owned());
                }
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comma => {}
                TokenKind::Pipe if tree.last().is_some_and(|last| last == "=") => {}
                TokenKind::Bytes => tree.push(byte_value(token.text())),
                _ => tree.push(token.text().to_owned()),
            },
        }
    }
    (tree, comments)
}

/// Reads a valid literal independently of the formatter so a change of encoding
/// must preserve every byte. Each byte maps to the character with that code point.
fn byte_value(literal: &str) -> String {
    let mut value = String::from("Bytes:");
    let literal = literal
        .strip_suffix('"')
        .expect("a byte literal ends in a quote");
    if let Some(body) = literal.strip_prefix("b64\"") {
        let mut buffer = 0u16;
        let mut bits = 0;
        for byte in body.trim_end_matches('=').bytes() {
            let digit = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => panic!("invalid digit in a base64 literal"),
            };
            buffer = (buffer << 6) | u16::from(digit);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                value.push(char::from((buffer >> bits) as u8));
            }
        }
    } else {
        let mut body = literal
            .strip_prefix("b\"")
            .expect("a byte literal has a prefix");
        while let Some(byte) = body.as_bytes().first() {
            if *byte == b'\\' {
                let escaped = body
                    .strip_prefix("\\x")
                    .expect("a byte escape starts with \\x");
                let (digits, rest) = escaped.split_at(2);
                value.push(char::from(
                    u8::from_str_radix(digits, 16).expect("a byte escape has two hex digits"),
                ));
                body = rest;
            } else {
                value.push(char::from(*byte));
                body = &body[1..];
            }
        }
    }
    value
}
