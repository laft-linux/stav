//! Checks that accepted root values render to stable, formatted source.

#![no_main]
#![forbid(unsafe_code)]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use stav::{
    Edition, Host, ImportRoot, Limits, MAX_SOURCE_LEN, MemoryLoader, RootSpec, Source, SymbolType,
    Value,
};

fn first_oversized_field(input: &str) -> Option<&'static str> {
    if input.len() > MAX_SOURCE_LEN {
        return Some("Root.text");
    }
    let mut len = "text = \"\"\n".len();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        len += match c {
            '\\' | '"' | '\n' | '\r' | '\t' | '\0' => 2,
            '#' if chars.peek() == Some(&'{') => 2,
            c if c.is_control() => r"\u{}".len() + (c as u32).ilog(16) as usize + 1,
            c => c.len_utf8(),
        };
        if len > MAX_SOURCE_LEN {
            return Some("Root.text");
        }
    }
    (len + "data = exact(none)\n".len() > MAX_SOURCE_LEN).then_some("Root.data")
}

fuzz_target!(|input: &str| {
    // Two source files and their delimiter bound every supported structured input.
    const DELIMITER: &str = "\n#-\n";
    let input = &input[..input.ceil_char_boundary(2 * MAX_SOURCE_LEN + DELIMITER.len())];
    let parts = input.split_once(DELIMITER);
    let symbol = input.strip_prefix("symbol:").filter(|s| s.len() <= 1024);
    let (schema, body) = if symbol.is_some() {
        ("struct Root { token: Token }", "")
    } else {
        parts.unwrap_or(("struct Root { text: Str = \"\", data: Data = none }", ""))
    };
    let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", body));
    host.symbols.push(SymbolType {
        name: "Token".into(),
        constructor: "token".into(),
        words: input.len() & 1 == 0,
        strings: input.len() & 2 == 0,
        parse: |s| Ok(s.to_owned()),
        values: vec![],
        complete: false,
        values_from: None,
    });
    host.prelude.push(Source::new("schema.stav", schema));
    let root = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = match stav::check(&host, &root) {
        Ok(checked) => checked,
        Err(_) if parts.is_some() => return,
        Err(errors) => panic!("the fixed string schema must check: {errors}"),
    };
    let mut limits = Limits::default();
    if parts.is_some() {
        limits.steps = 100_000;
    }
    let dest = Path::new("app/sub/out.stav");
    let evaluated;
    let text;
    let (value, source) = if let Some(symbol) = symbol {
        text = Value::Struct {
            name: "Root".into(),
            fields: vec![(
                "token".into(),
                Value::Symbol {
                    ty: "Token".into(),
                    text: symbol.into(),
                },
            )],
        };
        let source = checked
            .render_stav(dest, &text, &limits, Edition::FIRST)
            .expect("a symbol has a source spelling");
        let editable = checked
            .render_stav_source(dest, &text, &limits, Edition::FIRST)
            .expect("the symbol writes at normal priority");
        assert_eq!(editable, source);
        let path = stav::AttrPath::new(["token"]);
        let literal = checked
            .render_stav_at(dest, &path, text.get("token").unwrap(), Edition::FIRST)
            .unwrap();
        assert_eq!(
            Ok(&source),
            stav::format(&format!("token = {literal}\n")).as_ref()
        );
        (&text, source)
    } else if parts.is_none() {
        text = Value::Struct {
            name: "Root".into(),
            fields: vec![
                ("text".into(), Value::Str(input.into())),
                ("data".into(), Value::None),
            ],
        };
        let rendered = checked.render_stav(dest, &text, &limits, Edition::FIRST);
        if let Some(field) = first_oversized_field(input) {
            let errors = rendered.expect_err("the escaped document exceeds the source limit");
            assert_eq!(errors.len(), 1, "{errors}");
            let error = &errors.iter().next().unwrap().diagnostic;
            assert_eq!(error.code, "E0807", "{errors}");
            assert!(
                error.message
                    == format!(
                        "the root value exceeds the source file size limit of {MAX_SOURCE_LEN} bytes at field `{field}`"
                    )
                    || (input.len() >= MAX_SOURCE_LEN
                        && error.message
                            == "field `Root.text`: the quoted text exceeds the source file size limit"),
                "{errors}"
            );
            return;
        }
        let source = rendered.expect("the escaped document fits the source limit");
        (&text, source)
    } else {
        let Ok(result) = checked.eval(&limits) else {
            return;
        };
        evaluated = result;
        let value = evaluated.value();
        let Ok(source) = checked.render_stav(dest, value, &limits, Edition::FIRST) else {
            return;
        };
        (value, source)
    };
    assert_eq!(stav::format(&source).as_ref(), Ok(&source));
    let mut reader = Host::new(MemoryLoader::new().with_file(dest, source.clone()));
    reader.symbols = host.symbols;
    reader.prelude = host.prelude.clone();
    let written = RootSpec::new("Root", vec![dest.into()], root.import_roots.clone());
    let checked = stav::check(&reader, &written).expect("rendered source checks");
    let warnings = checked.warnings();
    assert!(
        warnings.iter().all(|warning| warning
            .file
            .and_then(|file| warnings.file_name(file))
            .is_none_or(|name| Path::new(name) != dest)),
        "{warnings}"
    );
    let reread = checked.eval(&limits).expect("rendered source evaluates");
    assert_eq!(reread.value(), value);
    assert_eq!(
        checked.render_stav(dest, reread.value(), &limits, Edition::FIRST),
        Ok(source)
    );
});
