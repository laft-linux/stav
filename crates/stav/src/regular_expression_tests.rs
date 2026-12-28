use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use super::{Automaton, Invalid, Measure, Parsed, Pattern, Scratch, Stopped};

fn measured(text: &str) -> (u64, u64) {
    let Measure { size, width, .. } = Parsed::new(text).expect("the syntax is right").measure;
    (size, width)
}

#[test]
fn a_pattern_is_measured_on_its_syntax() {
    for (text, size, width) in [
        ("", 1, 1),
        ("a", 1, 1),
        ("^", 1, 1),
        (r"\b", 1, 1),
        ("é", 4, 4),
        ("(?i)a", 1 + 1 + 4, 1 + 4),
        ("(?i)1", 1 + 1 + 1, 1 + 1),
        ("[a-z]", 1, 1),
        ("[a-z0-9-]", 3, 1),
        ("[^a]", 41, 4),
        ("[a-é]", 41, 4),
        ("[[:alpha:]_]", 2, 1),
        ("[[:^alpha:]]", 41, 4),
        ("(?i:[a-z])", 41 + 2, 4 + 1),
        ("(?i:[0-9])", 1 + 2, 1 + 1),
        (".", 40, 4),
        (r"\s", 40, 4),
        (r"[\s,]", 81, 4),
        (r"\d", 600, 4),
        (r"\w", 6_400, 4),
        (r"\pL", 3_000, 4),
        (r"(?i:\pL)", 20_000 + 2, 4 + 1),
        (r"(?i:[é-\x{1000}])", 40 + 3_000 + 386 + 2, 4 + 1),
        ("(a)", 1 + 2, 1 + 1),
        ("(?:a)", 1 + 2, 1 + 1),
        ("ab", 3, 2),
        ("a|b", 3, 2),
        ("a*", 2, 1),
        ("a{0}", 2, 1),
        ("a{3}", 6, 3),
        ("a{3,}", 6, 3),
        ("a{3,5}", 10, 5),
        ("[a-z][a-z0-9-]{0,62}", 250, 63),
        ("(?:a7b?){1,900}", 7_200, 3_600),
        ("(?:a{10}){10}", 230, 110),
        (
            "(?:(?:(?:(?:(?:a{4000000000}){4000000000}){4000000000}))){4000000000}",
            u64::MAX,
            u64::MAX,
        ),
    ] {
        assert_eq!(measured(text), (size, width), "{text}");
    }
}

#[test]
fn a_flag_holds_until_its_group_ends() {
    assert_eq!(measured("((?i)a|a)a"), (15, 11));
}

#[test]
fn compiling_and_matching_cost_what_the_pattern_can_need() {
    let name = Pattern::new("[a-z][a-z0-9-]{0,62}").expect("a pattern");
    assert_eq!(name.match_steps("twenty-bytes-of-text"), 79);
    for (text, steps, bytes) in [
        ("(?:a7b?){1,900}", 7_200, 234_511),
        (r"\w+", 6_401, 208_931),
    ] {
        let charge = Pattern::new(text).expect("a pattern").charge();
        assert_eq!((charge.steps, charge.bytes), (steps, bytes), "{text}");
    }
    let groups = Pattern::new("(a?)(b?)").expect("a pattern");
    let charge = groups.captures_charge(&"a".repeat(32));
    assert_eq!(groups.match_steps(&"a".repeat(32)), 8);
    assert_eq!((charge.steps, charge.bytes), (8 + 1, 32 * 4 * 2));
}

#[test]
fn the_compiled_form_bounds_repetitions() {
    for (part, largest) in [
        (r"\w", 50),
        (".", 2_471),
        ("(a|bc)", 4_227),
        ("(?:a{0,30})", 471),
        ("a", 32_762),
    ] {
        let repeated = |times: usize| Pattern::new(&format!("{part}{{{times}}}"));
        assert!(repeated(largest).is_ok(), "{part}{{{largest}}}");
        assert_eq!(
            repeated(largest + 1).err(),
            Some(Invalid::Limit("its compiled form is larger than 1 MiB")),
            "{part}"
        );
    }
    assert!(Pattern::new("a{0,14560}").is_ok());
    assert!(Pattern::new("a{0,14561}").is_err());
}

#[test]
fn a_pattern_that_is_written_too_large_is_refused_before_it_is_compiled() {
    let classes = format!("(?i){}", r"\pL".repeat(8_000));
    assert_eq!(
        Parsed::new(&classes).err(),
        Some(Invalid::Limit("its written size is larger than 500000"))
    );
    assert_eq!(
        Parsed::new(&"a".repeat(128 * 1024 + 1)).err(),
        Some(Invalid::Limit("its text is longer than 128 KiB"))
    );
}

/// Compiles `text` as another engine does that matches whole strings.
fn reference(text: &str) -> Option<regex::Regex> {
    regex::RegexBuilder::new(&format!("\\A(?:{text})\\z"))
        .size_limit(super::MAX_COMPILED)
        .build()
        .ok()
}

fn patterns() -> impl Strategy<Value = String> {
    let atoms = select(vec![
        "a",
        "b",
        "ab",
        "é",
        r"\w",
        r"\d",
        r"\s",
        ".",
        "[ab]",
        "[^a]",
        r"\b",
        r"\B",
        "^",
        "$",
        "(?m:^)",
        "(?m:$)",
        r"\pL",
        "(?i:k)",
        "",
        r"(?-u:\b)",
        r"\b{start}",
        r"\b{end-half}",
    ]);
    let atoms = atoms.prop_map(str::to_owned);
    atoms.prop_recursive(5, 24, 2, |inner| {
        let times = select(vec![
            "*", "+", "?", "*?", "+?", "??", "{2}", "{1,3}", "{0,2}?", "{0}",
        ]);
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{a}{b}")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("(?:{a}|{b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a}|{b})")),
            inner.clone().prop_map(|a| format!("({a})")),
            (inner, times).prop_map(|(a, times)| format!("(?:{a}){times}")),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]
    #[test]
    fn answers_and_groups_are_those_of_another_engine(
        pattern in patterns(),
        texts in vec("[abéK\\n 1\u{212a}_]{0,7}", 8),
    ) {
        let reference = reference(&pattern).expect("the generated pattern is valid");
        let pattern = Pattern::new(&pattern).expect("the generated pattern is valid");
        let mut scratch = Scratch::default();
        for text in &texts {
            let automaton = Automaton::default();
            automaton.build(&pattern.nfa);
            let found = automaton.is_match(&pattern.nfa, text.as_bytes(), &mut scratch.steps, &mut || false);
            let alone = scratch.is_match(&pattern, text);
            prop_assert!(matches!(found, Ok(answer) if answer.is_none_or(|answer| answer == alone)));
            let expected: Option<Vec<&str>> = reference
                .captures(text)
                .map(|all| all.iter().skip(1).map(|one| one.map_or("", |one| one.as_str())).collect());
            prop_assert_eq!(alone, expected.is_some());
            let found = pattern.captures(text, &mut scratch, &mut || false);
            prop_assert_eq!(found, Ok(expected), "{:?} on {:?}", pattern.text(), text);
        }
    }
}

#[test]
fn a_match_ends_when_it_is_stopped() {
    let pattern = Pattern::new("(?:a{0,1000})*b").expect("a pattern");
    let text = "a".repeat(1 << 16);
    let mut scratch = Scratch::default();
    let mut questions = 0;
    let answer = pattern.matches(&text, &mut scratch, &mut || {
        questions += 1;
        questions > 3
    });
    assert_eq!((answer, questions), (Err(Stopped), 4));
    assert!(scratch.is_match(&pattern, "aab"));
}

#[test]
fn a_pattern_answers_the_same_after_it_read_much_text() {
    let mut scratch = Scratch::default();
    for (pattern, yes, no) in [
        ("[a-z-]+[0-9]*5", "alpha-beta-15", "alpha-beta-16"),
        (r"(?:\w+\b ?)+", "one två three", "one, two"),
        ("(?:a|aa){1,400}b", "aaaaaaab", "aaaaaaaba"),
        ("", "", "a"),
    ] {
        let pattern = Pattern::new(pattern).expect("a pattern");
        for _ in 0..1_000 {
            assert!(scratch.is_match(&pattern, yes), "{}", pattern.text());
            assert!(!scratch.is_match(&pattern, no), "{}", pattern.text());
        }
    }
}

#[test]
fn a_comment_does_not_hide_the_end_of_a_pattern() {
    let pattern = Pattern::new("(?x) a b # two letters").expect("a pattern");
    assert!(Scratch::default().is_match(&pattern, "ab"));
}

#[test]
fn a_group_that_is_never_repeated_is_none_of_the_groups() {
    let pattern = Pattern::new("(a)(?:(b)){0}").expect("a pattern");
    let found = pattern.captures("a", &mut Scratch::default(), &mut || false);
    assert_eq!(found, Ok(Some(vec!["a"])));
}
