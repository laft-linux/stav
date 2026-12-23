use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use insta::assert_snapshot;

use super::*;
use crate::value::Value;

type TyFn = fn() -> StavTy;

fn data(value: Value) -> HostValue {
    HostValue::Data(value)
}

fn int(i: i64) -> HostValue {
    data(Value::Int(i))
}

#[test]
fn a_detached_context_has_no_call() {
    let cx = CallCx::detached(7);
    assert_eq!(cx.string_limit(), 7);
    assert!(!cx.cancelled());
    assert_eq!(cx.deadline(), None);
    cx.record_input("a", crate::Digest::new([1; 32]));
}

fn cx() -> CallCx<'static> {
    CallCx::detached(crate::Limits::default().string_bytes)
}

fn call<F: HostFunction<M>, M>(
    f: HostFn<F, M>,
    args: Vec<HostValue>,
) -> Result<HostValue, HostError> {
    f.register().0.call(&cx(), args)
}

fn cost<F: HostFunction<M>, M>(
    f: HostFn<F, M>,
    args: &[HostValue],
) -> Result<Option<u64>, HostError> {
    f.register()
        .0
        .cost
        .map(|cost| cost(args.to_vec()))
        .transpose()
}

fn is_opaque(ty: &StavTy, rust_type: &str) -> bool {
    matches!(ty, StavTy::Opaque { id, rust_type: r, .. } if *id == TypeId::of::<Dir>() && r.ends_with(rust_type))
}

#[test]
fn built_in_types_give_their_stav_types() {
    let cases: Vec<(TyFn, &str)> = vec![
        (String::ty, "Str"),
        (i64::ty, "Int"),
        (u8::ty, "Int"),
        (usize::ty, "Int"),
        (f32::ty, "Float"),
        (bool::ty, "Bool"),
        (Value::ty, "Data"),
        (<Vec<String>>::ty, "List<Str>"),
        (<BTreeSet<i64>>::ty, "Set<Int>"),
        (<BTreeMap<String, Vec<bool>>>::ty, "Map<Str, List<Bool>>"),
        (<Option<Vec<i64>>>::ty, "Option<List<Int>>"),
        (<Vec<Vec<i64>>>::ty, "List<List<Int>>"),
        (<Vec<Event>>::ty, "List<Event>"),
    ];
    for (ty, text) in cases {
        assert_eq!(ty().to_string(), text, "{text}");
    }
    assert_eq!(
        <Vec<Vec<i64>>>::ty(),
        StavTy::List(Box::new(StavTy::List(Box::new(StavTy::Int))))
    );
    assert_eq!(Event::ty(), StavTy::nominal::<Event>("Event"));
    assert_eq!(
        Event::ty(),
        StavTy::Nominal {
            id: TypeId::of::<Event>(),
            name: "Event".to_owned(),
            rust_type: "Event".to_owned(),
        }
    );
    assert_eq!(<Vec<Event>>::ty().leaves(), vec![&Event::ty()]);
    assert!(String::ty().leaves().is_empty());
    assert_eq!(Event::declaration().as_deref(), Some(EVENT_DECLARATION));
    assert_eq!(String::declaration(), None);
}

#[test]
fn built_in_types_convert_both_ways() {
    assert_eq!(
        String::from_stav(data(Value::Str("é".to_owned()))).unwrap(),
        "é"
    );
    assert_eq!(
        String::to_stav("x".to_owned()).unwrap(),
        data(Value::Str("x".to_owned()))
    );
    assert!(bool::from_stav(data(Value::Bool(true))).unwrap());
    assert_eq!(bool::to_stav(false).unwrap(), data(Value::Bool(false)));
    assert_eq!(i64::from_stav(int(-5)).unwrap(), -5);
    assert_eq!(i64::to_stav(-5).unwrap(), int(-5));
    assert_eq!(u8::from_stav(int(255)).unwrap(), 255);
    assert_eq!(u8::to_stav(255).unwrap(), int(255));
    assert_eq!(i8::from_stav(int(-128)).unwrap(), -128);
    assert_eq!(usize::from_stav(int(7)).unwrap(), 7);
    assert_eq!(u64::to_stav(i64::MAX as u64).unwrap(), int(i64::MAX));
    assert_eq!(f64::from_stav(data(Value::Float(1.5))).unwrap(), 1.5);
    assert_eq!(f64::to_stav(1.5).unwrap(), data(Value::Float(1.5)));
    assert_eq!(f32::from_stav(data(Value::Float(1.5))).unwrap(), 1.5);
    assert_eq!(f32::to_stav(1.5).unwrap(), data(Value::Float(1.5)));

    let list = data(Value::List(vec![Value::Int(2), Value::Int(1)]));
    assert_eq!(<Vec<i64>>::from_stav(list.clone()).unwrap(), vec![2, 1]);
    assert_eq!(<Vec<i64>>::to_stav(vec![2, 1]).unwrap(), list);

    let unsorted = data(Value::Set(vec![
        Value::Str("b".to_owned()),
        Value::Str("a".to_owned()),
    ]));
    let back = <BTreeSet<String>>::from_stav(unsorted.clone()).unwrap();
    assert_eq!(back.into_iter().collect::<Vec<_>>(), ["a", "b"]);
    let sorted = data(Value::Set(vec![
        Value::Str("a".to_owned()),
        Value::Str("b".to_owned()),
    ]));
    assert_eq!(
        <BTreeSet<String>>::to_stav(["a", "b"].into_iter().map(str::to_owned).collect()).unwrap(),
        sorted
    );

    let unsorted = data(Value::Map(vec![
        ("b".to_owned(), Value::Int(2)),
        ("a".to_owned(), Value::Int(1)),
    ]));
    let back = <BTreeMap<String, i64>>::from_stav(unsorted.clone()).unwrap();
    assert_eq!(
        back.into_iter().collect::<Vec<_>>(),
        [("a".to_owned(), 1), ("b".to_owned(), 2)]
    );
    let sorted = data(Value::Map(vec![
        ("a".to_owned(), Value::Int(1)),
        ("b".to_owned(), Value::Int(2)),
    ]));
    assert_eq!(
        <BTreeMap<String, i64>>::to_stav(
            [("a".to_owned(), 1), ("b".to_owned(), 2)]
                .into_iter()
                .collect()
        )
        .unwrap(),
        sorted
    );

    assert_eq!(<Option<String>>::to_stav(None).unwrap(), data(Value::None));
    assert_eq!(
        <Option<String>>::to_stav(Some("x".to_owned())).unwrap(),
        data(Value::Str("x".to_owned()))
    );
    assert_eq!(
        <Option<String>>::from_stav(data(Value::None)).unwrap(),
        None
    );
    assert_eq!(<Option<i64>>::from_stav(int(3)).unwrap(), Some(3));
    assert_eq!(
        <Option<Vec<i64>>>::to_stav(Some(vec![1])).unwrap(),
        data(Value::List(vec![Value::Int(1)]))
    );

    let value = Value::Variant {
        ty: "Color".to_owned(),
        name: "red".to_owned(),
        fields: None,
    };
    assert_eq!(Value::from_stav(data(value.clone())).unwrap(), value);
    assert_eq!(Value::to_stav(value.clone()).unwrap(), data(value));

    let event = Event {
        name: "click".to_owned(),
        weight: 3,
    };
    assert_eq!(Event::to_stav(event.clone()).unwrap(), data(event_value()));
    assert_eq!(Event::from_stav(data(event_value())).unwrap(), event);
}

fn event_value() -> Value {
    Value::Struct {
        name: "Event".to_owned(),
        fields: vec![
            ("name".to_owned(), Value::Str("click".to_owned())),
            ("weight".to_owned(), Value::Int(3)),
        ],
    }
}

#[test]
fn a_value_that_does_not_fit_the_rust_type_is_refused() {
    let errors = [
        u8::from_stav(int(300)).unwrap_err(),
        i8::from_stav(int(-129)).unwrap_err(),
        u32::from_stav(int(-1)).unwrap_err(),
        i64::from_stav(data(Value::Str("1".to_owned()))).unwrap_err(),
        String::from_stav(int(1)).unwrap_err(),
        bool::from_stav(data(Value::None)).unwrap_err(),
        f64::from_stav(data(Value::Float(f64::NAN))).unwrap_err(),
        f32::from_stav(data(Value::Float(1e300))).unwrap_err(),
        <Vec<i64>>::from_stav(data(Value::List(vec![
            Value::Int(1),
            Value::Str("x".to_owned()),
        ])))
        .unwrap_err(),
        <Vec<i64>>::from_stav(data(Value::Set(vec![]))).unwrap_err(),
        <Option<u8>>::from_stav(int(300)).unwrap_err(),
        u64::to_stav(u64::MAX).unwrap_err(),
        usize::to_stav(usize::try_from(i64::MAX).unwrap() + 1).unwrap_err(),
        f64::to_stav(f64::INFINITY).unwrap_err(),
        f32::to_stav(f32::NAN).unwrap_err(),
        <Vec<f64>>::to_stav(vec![1.0, f64::NAN]).unwrap_err(),
        <Option<i64>>::from_stav(HostValue::from(Capability::new(1u8)))
            .map(|_| ())
            .unwrap_err(),
        <Vec<Capability<Dir>>>::to_stav(vec![Capability::new(Dir { depth: 1 })]).unwrap_err(),
        Event::from_stav(int(1)).unwrap_err(),
        Event::from_stav(data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![("name".to_owned(), Value::Str("x".to_owned()))],
        }))
        .unwrap_err(),
    ];
    assert_snapshot!(
        errors.join("\n"),
        @r"
        `300` does not fit the Rust type `u8`
        `-129` does not fit the Rust type `i8`
        `-1` does not fit the Rust type `u32`
        expected `Int`
        expected `Str`
        expected `Bool`
        expected a finite `Float`
        expected a finite `Float` that fits
        expected `Int`
        expected a list
        `300` does not fit the Rust type `u8`
        `18446744073709551615` does not fit `Int`
        `9223372036854775808` does not fit `Int`
        a `Float` must be finite
        a `Float` must be finite
        a `Float` must be finite
        expected `Int`
        a list cannot hold a capability
        expected `Event`
        expected the field `weight` of `Event`
        "
    );
}

#[test]
fn a_capability_is_erased_and_recovered() {
    let cap = Capability::new(Dir { depth: 3 });
    let erased = HostValue::from(cap.clone());
    assert_eq!(erased.clone(), HostValue::from(cap.clone()));
    assert_ne!(erased, HostValue::from(Capability::new(Dir { depth: 3 })));
    assert_ne!(erased, int(3));
    let back = <Capability<Dir>>::from_stav(erased.clone()).unwrap();
    assert_eq!(back.depth, 3);
    assert!(Arc::ptr_eq(&back.0, &cap.0));
    assert!(<Capability<String>>::from_stav(erased.clone()).is_err());
    assert!(Value::from_stav(erased.clone()).is_err());
    assert_snapshot!(
        [
            <Capability<String>>::from_stav(erased.clone()).map(|_| ()).unwrap_err(),
            Value::from_stav(erased.clone()).map(|_| ()).unwrap_err(),
            <Capability<Dir>>::from_stav(int(1)).map(|_| ()).unwrap_err(),
        ]
        .join("\n"),
        @r"
        expected a capability of `String`
        a capability is not `Data`
        expected a capability
        "
    );

    let ty = <Capability<Dir>>::ty();
    assert!(is_opaque(&ty, "Dir"));
    assert_eq!(ty.to_string(), "Dir");
    assert_eq!(<Capability<Dir>>::declaration(), None);
    assert_eq!(*Capability::new("dir".to_owned()), "dir");
}

#[test]
fn a_host_fn_converts_its_arguments_and_result() {
    let add = HostFn::new(|_cx: &CallCx, a: i64, b: i64| Ok(a + b));
    assert!(add.register().1);
    assert_eq!(
        call(
            HostFn::new(|_cx: &CallCx, a: i64, b: i64| Ok(a + b)),
            vec![int(2), int(3)]
        )
        .unwrap(),
        int(5)
    );
    assert!(
        !HostFn::new(|_cx: &CallCx| Ok(1))
            .deterministic(false)
            .register()
            .1
    );

    let shout = HostFn::new(|_cx: &CallCx, s: String| Ok(format!("{s}!")));
    assert_eq!(
        call(shout, vec![data(Value::Str("hey".to_owned()))]).unwrap(),
        data(Value::Str("hey!".to_owned()))
    );

    let message = |s: &str| format!("cannot read {s}");
    let failing = HostFn::new(move |_cx: &CallCx, s: String| Err::<i64, _>(message(&s).into()));
    let from = HostFn::new(move |_cx: &CallCx, s: String| {
        Err::<i64, HostError>(HostError::from(message(&s)))
    });
    let variant =
        HostFn::new(move |_cx: &CallCx, s: String| Err::<i64, _>(HostError::Message(message(&s))));
    let expected = Err(HostError::Message("cannot read a".to_owned()));
    let arg = || vec![data(Value::Str("a".to_owned()))];
    assert_eq!(call(from, arg()), expected);
    assert_eq!(call(variant, arg()), expected);
    assert_eq!(call(failing, arg()), expected);
    let short = HostFn::new(|_cx: &CallCx, s: String| {
        if s.is_empty() {
            Err("empty".into())
        } else {
            Ok(s.len() as i64)
        }
    });
    assert_eq!(
        call(short, vec![data(Value::Str(String::new()))]),
        Err("empty".into())
    );

    let one = HostFn::new(|_cx: &CallCx| Ok(1));
    assert_eq!(call(one, vec![]).unwrap(), int(1));

    let sum = HostFn::new(|_cx: &CallCx, xs: Vec<i64>| Ok(xs.iter().sum::<i64>()));
    assert_eq!(
        call(
            sum,
            vec![data(Value::List(vec![
                Value::Int(1),
                Value::Int(2),
                Value::Int(3)
            ]))]
        )
        .unwrap(),
        int(6)
    );

    let weight = HostFn::new(|_cx: &CallCx, e: Event| Ok(e.weight));
    assert_eq!(call(weight, vec![data(event_value())]).unwrap(), int(3));

    let byte = HostFn::new(|_cx: &CallCx, b: u8| Ok(b as i64));
    let too_big = HostError::from(<u8 as StavType>::from_stav(int(300)).unwrap_err());
    assert_eq!(call(byte, vec![int(300)]), Err(too_big.clone()));
    assert_eq!(
        call(
            HostFn::new(|_cx: &CallCx, b: u8| Ok(b as i64)),
            vec![int(255)]
        ),
        Ok(int(255))
    );

    let beyond = HostFn::new(|_cx: &CallCx, n: u64| Ok(n + 1));
    assert_eq!(
        call(beyond, vec![int(i64::MAX)]),
        Err(HostError::from(
            <u64 as StavType>::to_stav(1 + i64::MAX as u64).unwrap_err()
        ))
    );
}

#[test]
fn a_custom_cost_sees_the_converted_arguments() {
    let plain = HostFn::new(|_cx: &CallCx, s: String| Ok(s.len() as i64));
    assert_eq!(
        cost(plain, &[data(Value::Str("abc".to_owned()))]).unwrap(),
        None
    );

    let priced = HostFn::new(|_cx: &CallCx, _s: String, n: i64| Ok(n))
        .cost(|args: &(String, i64)| args.0.len() as u64 + args.1.unsigned_abs());
    let args = [data(Value::Str("abcd".to_owned())), int(6)];
    assert_eq!(cost(priced, &args).unwrap(), Some(10));

    let byte =
        HostFn::new(|_cx: &CallCx, b: u8| Ok(b as i64)).cost(|args: &(u8,)| u64::from(args.0));
    assert_eq!(
        cost(byte, &[int(300)]),
        Err(HostError::from(
            <u8 as StavType>::from_stav(int(300)).unwrap_err()
        ))
    );

    let one = HostFn::new(|_cx: &CallCx| Ok(1)).cost(|_: &()| 9);
    assert_eq!(cost(one, &[]).unwrap(), Some(9));
}

#[test]
fn a_host_function_receives_the_owned_byte_buffer() {
    let bytes = vec![0, 255, 128];
    let address = bytes.as_ptr().addr();
    let function = HostFn::new(move |bytes: Box<[u8]>| {
        assert_eq!(bytes.as_ptr().addr(), address);
        Ok(bytes)
    });
    assert_eq!(
        call(function, vec![data(Value::Bytes(bytes))]).unwrap(),
        data(Value::Bytes(vec![0, 255, 128]))
    );
}

#[test]
fn a_custom_cost_can_consume_its_argument_without_affecting_invocation() {
    use std::sync::atomic::{AtomicI64, Ordering};

    struct Counter(AtomicI64);

    impl StavType for Counter {
        fn ty() -> StavTy {
            StavTy::Int
        }

        fn declaration() -> Option<String> {
            None
        }

        fn from_stav(value: HostValue) -> Result<Self, String> {
            i64::from_stav(value).map(|n| Self(AtomicI64::new(n)))
        }

        fn to_stav(self) -> Result<HostValue, String> {
            self.0.into_inner().to_stav()
        }
    }

    let function = HostFn::new(|n: Counter| Ok(n.0.into_inner()))
        .cost(|(n,)| n.0.swap(0, Ordering::Relaxed).unsigned_abs());
    let checked = checked_call("", "17", function);
    let result = checked.eval(&crate::Limits::default()).unwrap();
    assert_eq!(result.value().get("n"), Some(&Value::Int(17)));
}

fn checked_call<F: HostFunction<M>, M>(
    declarations: &str,
    argument: &str,
    function: HostFn<F, M>,
) -> crate::Checked {
    let source = format!(
        "import \"ns/example\" as api\n{declarations}\nstruct Root {{ n: Int = api.count({argument}) }}\n"
    );
    let loader = crate::MemoryLoader::new().with_file("app/main.stav", source);
    let mut builder = crate::HostBuilder::new(loader);
    builder.module("ns/example").function("count", function);
    let host = builder.build().unwrap();
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&host, &root).unwrap()
}

#[test]
fn custom_cost_charges_each_byte_copy_before_the_callback_runs() {
    use std::sync::atomic::{AtomicBool, Ordering};

    const SIZE: usize = 4096;
    let declaration = format!("let blob = b\"{}\"", "x".repeat(SIZE));
    for (argument, occurrences) in [("blob", 1), ("{ chunks = [blob, blob] }", 2)] {
        let called = Arc::new(AtomicBool::new(false));
        let observed = called.clone();
        let function = HostFn::new(|_: Value| Ok(1_i64));
        let tight = crate::Limits {
            value_bytes: (SIZE * (2 * occurrences) + SIZE / 2) as u64,
            ..crate::Limits::default()
        };
        let plain = checked_call(&declaration, argument, function);
        assert_eq!(
            plain.eval(&tight).unwrap().value().get("n"),
            Some(&Value::Int(1))
        );

        let function = HostFn::new(|_: Value| Ok(1_i64)).cost(move |_| {
            observed.store(true, Ordering::Relaxed);
            0
        });
        let checked = checked_call(&declaration, argument, function);
        let errors = checked.eval(&tight).unwrap_err();
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.code,
            "E0612",
            "{errors}"
        );
        assert!(!called.load(Ordering::Relaxed));

        let enough = crate::Limits {
            value_bytes: tight.value_bytes + 2 * SIZE as u64,
            ..tight
        };
        assert_eq!(
            checked.eval(&enough).unwrap().value().get("n"),
            Some(&Value::Int(1))
        );
        assert!(called.load(Ordering::Relaxed));
    }
}

#[test]
fn a_custom_cost_charges_list_elements_even_when_their_bytes_are_empty() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let argument = format!("[{}]", vec!["b\"\""; 1024].join(", "));
    let limits = crate::Limits {
        value_bytes: 300 * 1024,
        ..crate::Limits::default()
    };
    let function = || HostFn::new(|_: Value| Ok(1_i64));
    let plain = checked_call("", &argument, function());
    assert_eq!(
        plain.eval(&limits).unwrap().value().get("n"),
        Some(&Value::Int(1))
    );

    let called = Arc::new(AtomicBool::new(false));
    let observed = called.clone();
    let priced = checked_call(
        "",
        &argument,
        function().cost(move |_| {
            observed.store(true, Ordering::Relaxed);
            0
        }),
    );
    let errors = priced.eval(&limits).unwrap_err();
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0612",
        "{errors}"
    );
    assert!(!called.load(Ordering::Relaxed));
}

#[test]
fn a_custom_cost_applies_to_zero_argument_calls_with_or_without_context() {
    let with_context = HostFn::new(|cx: &CallCx| Ok(cx.string_limit() as i64))
        .cost(|()| 9)
        .register()
        .0;
    let without_context = HostFn::new(|| Ok(3_i64)).cost(|()| 5).register().0;
    for (function, fuel, result) in [(with_context, 9, 7), (without_context, 5, 3)] {
        assert_eq!(function.cost.as_ref().unwrap()(vec![]).unwrap(), fuel);
        assert_eq!(
            function.call(&CallCx::detached(7), vec![]).unwrap(),
            int(result)
        );
    }
}

#[test]
fn a_host_destructor_panic_is_caught_when_the_call_exceeds_its_fuel() {
    struct PanicsOnDrop;

    impl StavType for PanicsOnDrop {
        fn ty() -> StavTy {
            StavTy::Bytes
        }

        fn declaration() -> Option<String> {
            None
        }

        fn from_stav(value: HostValue) -> Result<Self, String> {
            Box::<[u8]>::from_stav(value).map(|_| Self)
        }

        fn to_stav(self) -> Result<HostValue, String> {
            Ok(data(Value::Bytes(Vec::new())))
        }
    }

    impl Drop for PanicsOnDrop {
        fn drop(&mut self) {
            panic!("host argument dropped")
        }
    }

    let loader = crate::MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/bytes\" as api\nstruct Root { n: Int = api.count(b\"x\") }\n",
    );
    let mut builder = crate::HostBuilder::new(loader);
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = called.clone();
    builder.module("ns/bytes").function(
        "count",
        HostFn::new(move |_: PanicsOnDrop| {
            observed.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(1_i64)
        })
        .cost(|_| u64::MAX),
    );
    let host = builder.build().unwrap();
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    let checked = crate::check(&host, &root).unwrap();
    let errors = checked.eval(&crate::Limits::default()).unwrap_err();
    let diagnostic = &errors.iter().next().unwrap().diagnostic;
    assert_eq!(diagnostic.code, "E0615", "{errors}");
    assert!(
        diagnostic.message.contains("host argument dropped"),
        "{errors}"
    );
    assert!(!called.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn a_host_fn_takes_up_to_twelve_parameters() {
    let sum = HostFn::new(
        |_cx: &CallCx,
         a: i64,
         b: i64,
         c: i64,
         d: i64,
         e: i64,
         f: i64,
         g: i64,
         h: i64,
         i: i64,
         j: i64,
         k: i64,
         l: i64| { Ok(a + b + c + d + e + f + g + h + i + j + k + l) },
    );
    let args: Vec<HostValue> = (1..=12).map(int).collect();
    assert_eq!(call(sum, args).unwrap(), int(78));
}

#[test]
fn a_host_fn_takes_a_call_context_or_not() {
    let with_cx = HostFn::new(|_: &CallCx, a: i64, b: i64| Ok(a + b));
    let without_cx = HostFn::new(|a: i64, b: i64| Ok(a * b));
    assert_eq!(call(with_cx, vec![int(2), int(3)]).unwrap(), int(5));
    assert_eq!(call(without_cx, vec![int(2), int(3)]).unwrap(), int(6));
    assert_eq!(
        call(HostFn::new(|_: &CallCx| Ok(7)), vec![]).unwrap(),
        int(7)
    );
    assert_eq!(call(HostFn::new(|| Ok(8)), vec![]).unwrap(), int(8));

    let costed = HostFn::new(|s: String| Ok(s.len() as i64))
        .cost(|args: &(String,)| args.0.len() as u64 * 2);
    assert_eq!(
        cost(costed, &[data(Value::Str("abc".to_owned()))]).unwrap(),
        Some(6)
    );
}

#[test]
fn a_capability_crosses_a_host_fn_in_both_directions() {
    let narrow = HostFn::new(|_cx: &CallCx, dir: Capability<Dir>, name: String| {
        assert_eq!(name, "x");
        Ok(Capability::new(Dir {
            depth: dir.depth + 1,
        }))
    });
    let (callable, _, _) = narrow.register();
    let (params, result) = callable.signature();
    assert!(is_opaque(&params[0], "Dir"));
    assert_eq!(params[1], StavTy::Str);
    assert!(is_opaque(&result, "Dir"));

    let out = callable
        .call(
            &cx(),
            vec![
                HostValue::from(Capability::new(Dir { depth: 3 })),
                data(Value::Str("x".to_owned())),
            ],
        )
        .unwrap();
    assert_eq!(<Capability<Dir>>::from_stav(out).unwrap().depth, 4);

    let list = HostFn::new(|_cx: &CallCx, dirs: Vec<Capability<Dir>>| Ok(dirs.len() as i64));
    let (params, _) = list.register().0.signature();
    assert_eq!(params[0], StavTy::List(Box::new(<Capability<Dir>>::ty())));
}

#[test]
fn host_errors_display_what_is_wrong() {
    let errors = [
        HostError::from("boom"),
        HostError::Message("boom".to_owned()),
        HostError::Duplicate {
            module: "app/text".to_owned(),
            name: "slugify".to_owned(),
        },
        HostError::UndeclaredType {
            module: "app/text".to_owned(),
            function: "slugify".to_owned(),
            rust_type: "Event".to_owned(),
        },
        HostError::InvalidVersion {
            module: "app/text".to_owned(),
            version: "v 1".to_owned(),
        },
        HostError::NoReceiver {
            module: "app/fs".to_owned(),
            method: "read".to_owned(),
        },
        HostError::InvalidName {
            module: "app/text".to_owned(),
            name: "slug-".to_owned(),
        },
        HostError::DuplicateRustType {
            module: "app/rules".to_owned(),
            rust_type: "Event".to_owned(),
        },
        HostError::ModuleTwice {
            path: "app/text".to_owned(),
        },
    ];
    assert_eq!(errors[0], errors[1]);
    let shown: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_snapshot!(
        shown.join("\n"),
        @r"
        boom
        boom
        module `app/text` registers two functions or types named `slugify`
        function `app/text::slugify` takes or returns `Event`, which no host module declares
        module `app/text` has the version `v 1`, which is not 1 to 64 ASCII graphic characters
        method `app/fs::read` follows no opaque type, or does not take it as its first parameter
        module `app/text` registers `slug-`, which is not a name a Stav program can write
        module `app/rules` declares a type for `Event`, which is already declared
        module `app/text` is both in `host_modules` and built with `HostBuilder::module`
        "
    );
    let boxed: Box<dyn std::error::Error> = Box::new(errors[0].clone());
    assert_eq!(boxed.to_string(), "boom");
}

#[derive(Debug)]
struct Dir {
    depth: i64,
}

#[derive(Debug, Clone, PartialEq)]
struct Event {
    name: String,
    weight: i64,
}

const EVENT_DECLARATION: &str = "struct Event {\n  name: Str\n  weight: Int\n}\n";

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some(EVENT_DECLARATION.to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Struct { name, fields }) = value else {
            return Err("expected `Event`".to_owned());
        };
        if name != "Event" {
            return Err("expected `Event`".to_owned());
        }
        let field = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| data(v.clone()))
        };
        Ok(Self {
            name: String::from_stav(field("name").ok_or("expected the field `name` of `Event`")?)?,
            weight: i64::from_stav(
                field("weight").ok_or("expected the field `weight` of `Event`")?,
            )?,
        })
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![
                ("name".to_owned(), Value::Str(self.name)),
                ("weight".to_owned(), Value::Int(self.weight)),
            ],
        }))
    }
}
