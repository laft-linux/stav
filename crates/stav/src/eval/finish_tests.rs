//! Tests for finishing an evaluation.

use std::rc::Rc;

use super::super::val::{Holds, Seq, Size, Val};
use super::capability_error;
use crate::check::FileId;
use crate::host_fn::Capability;
use crate::span::{SourceSpan, Span};

struct Mark;

fn at() -> SourceSpan {
    SourceSpan {
        file: FileId::new(0),
        span: Span { start: 0, end: 0 },
    }
}

#[test]
fn a_value_that_holds_a_capability_is_e0821() {
    let value = Val::List(Rc::new(Seq {
        items: vec![Val::Capability(Capability::new(Mark).erase())],
        depth: 1,
        size: Size { parts: 2, text: 0 },
        holds: Holds::Known,
    }));
    let diagnostic = capability_error(&value, at()).expect("the value holds a capability");
    assert_eq!(diagnostic.code, "E0821");
    assert!(capability_error(&Val::Int(1), at()).is_none());
}
