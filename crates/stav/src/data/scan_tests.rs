//! The rules that the scanner shares with the lexer, compared with it.

use proptest::prelude::*;

use super::*;
use crate::lexer::single_token;
use crate::{TokenKind as T, lex};

fn scanner(text: &str) -> Scanner<'_> {
    Scanner::new(text, Edition::FIRST)
}

/// Returns what `read` gives for `text`, when it reads all of it.
fn whole<'de, R>(text: &'de str, read: impl FnOnce(&mut Scanner<'de>) -> Option<R>) -> Option<R> {
    let mut scanner = scanner(text);
    let result = read(&mut scanner)?;
    (scanner.pos == text.len()).then_some(result)
}

proptest! {
    #[test]
    fn words_are_those_of_the_lexer(text in "[ab_.019XZ-]{1,8}|none(\\.1|-a|\\.a)?|b6?4?") {
        let word = whole(&text, |s| s.word()).is_some();
        let kind = single_token(&text);
        let names = matches!(kind, Some(T::Ident | T::TypeIdent))
            || kind.is_some_and(|kind| T::keyword(&text, Edition::FIRST) == Some(kind));
        prop_assert_eq!(word, names, "{:?}", kind);
        let none = lex(&text).tokens[0].kind == T::NoneKw;
        let mut scanner = scanner(&text);
        prop_assert_eq!(scanner.eat_none(), none);
        prop_assert_eq!(scanner.pos, if none { "none".len() } else { 0 });
    }

    #[test]
    fn an_expected_key_is_the_next_word(key in "[ab](-?[ab1]|[.]1){0,2}", text in "[ab.1 =-]{0,6}") {
        let mut scanner = scanner(&text);
        if scanner.eat_key(&key) {
            let end = scanner.pos;
            scanner.pos = 0;
            prop_assert_eq!(scanner.word(), Some(key.as_str()));
            prop_assert_eq!(scanner.pos, end);
        }
    }

    #[test]
    fn numbers_are_the_decimal_ones_of_the_lexer(text in "[0-9]{1,3}|[0-9.eE+x_]{1,8}|[0-9]{18,20}|[0-9]{1,3}[.][0-9]{1,3}e[+-]?[0-9]{1,3}") {
        let number = whole(&text, |s| s.number(1, "a number").ok());
        let decimal = !text.contains(['_', 'x']) && !text.starts_with("0b") && !text.starts_with("0o");
        let expected = match single_token(&text) {
            Some(T::Int) if decimal => parse_int(&text).map(Number::Int),
            Some(T::Float) if decimal => parse_float(&text).map(Number::Float),
            _ => None,
        };
        prop_assert_eq!(number, expected);
    }

    #[test]
    fn strings_are_the_plain_ones_of_the_lexer(inner in "([a#{\"\\\\nu}0\u{e9} \n\r]|\\\\[n\"u#\\\\r0x]|\\\\u\\{[0-9a-fD]{0,7}\\}|[a-z ]{14,18}){0,6}") {
        let text = format!("\"{inner}\"");
        let read = whole(&text, |s| match s.string().ok()? {
            Text::Plain(text) => Some(text.to_owned()),
            Text::Decoded => Some(s.scratch.clone()),
        });
        let lexed = lex(&text);
        let kinds: Vec<T> = lexed.tokens.iter().map(|t| t.kind).collect();
        let plain = lexed.diagnostics.is_empty()
            && kinds.first() == Some(&T::StrStart)
            && kinds.iter().position(|kind| *kind == T::StrEnd) == Some(kinds.len() - 2)
            && !kinds.contains(&T::InterpStart);
        let expected = plain.then(|| {
            let parts = &lexed.tokens[1..lexed.tokens.len() - 2];
            let part = |token: &crate::Token| match token.kind {
                T::StrEscape => ast::unescape(token.text(&text)).map(String::from),
                _ => Some(token.text(&text).to_owned()),
            };
            parts.iter().map(part).collect::<Option<String>>()
        });
        prop_assert_eq!(read, expected.flatten());
    }

    #[test]
    fn byte_literals_are_those_of_the_lexer(text in "b(64)?\"([a-zA\"\\\\x0-9/=+\u{e9}\n]|\\\\x[0-9a-f]{2}|[A-Za-z]{4}){0,5}\"") {
        let read = whole(&text, |s| s.byte_literal().ok());
        prop_assert_eq!(read.is_some(), single_token(&text) == Some(T::Bytes));
    }

    #[test]
    fn a_line_and_column_do_not_depend_on_the_order_of_the_questions(
        text in "[a\u{e9}\n]{0,30}",
        offsets in proptest::collection::vec(0usize..40, 1..8),
    ) {
        let mut scanner = scanner(&text);
        for offset in offsets {
            let offset = text.char_indices().map(|(i, _)| i).nth(offset).unwrap_or(text.len());
            let before = &text[..offset];
            let line = before.split('\n').count();
            let column = before.split('\n').next_back().map_or(0, |l| l.chars().count()) + 1;
            prop_assert_eq!(scanner.line_column(offset), (line, column));
        }
    }
}
